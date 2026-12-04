use std::{
    io::{self, BufRead},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

use tokio::{
    net::TcpListener,
    signal,
    sync::{Semaphore, mpsc, watch},
};
use tracing::{debug, info, warn};

use crate::{
    Config,
    admin::{AdminError, AdminStore},
    authentication::LoginService,
    block_ticks::BlockTickManager,
    commands::{self, CommandContext, CommandSender},
    connection,
    game_state::GameState,
    entities::EntityManager,
    players::PlayerRegistry,
    world::{World, WorldError},
};

#[derive(Debug, thiserror::Error)]
pub enum ServerError {
    #[error(transparent)]
    Authentication(#[from] crate::authentication::AuthenticationError),
    #[error(transparent)]
    World(#[from] WorldError),
    #[error(transparent)]
    Game(#[from] crate::game_state::GameStateError),
    #[error(transparent)]
    Admin(#[from] AdminError),
}

pub struct Server {
    config: Arc<Config>,
    login: Arc<LoginService>,
    world: Arc<World>,
    players: Arc<PlayerRegistry>,
    entities: Arc<EntityManager>,
    block_ticks: Arc<BlockTickManager>,
    game: Arc<GameState>,
    admin: Arc<AdminStore>,
}

impl Server {
    pub fn new(config: Config) -> Result<Self, ServerError> {
        Self::with_root(config, PathBuf::from("."))
    }

    pub fn with_root(config: Config, root: PathBuf) -> Result<Self, ServerError> {
        let login = Arc::new(LoginService::new(config.login.clone())?);
        let world = Arc::new(World::open(config.world.clone())?);
        let game = GameState::load(&config.world.path, &config.game)?;
        let players = Arc::new(PlayerRegistry::new());
        let players_for_light = players.clone();
        world.set_light_update_hook(Arc::new(move |dim, cx, cz, payload| {
            players_for_light.broadcast_in_chunk(
                dim,
                cx,
                cz,
                crate::players::Packet::new(mc_protocol::play::SERVER_UPDATE_LIGHT_ID, payload),
                None,
            );
        }));
        let admin = AdminStore::load(
            &root,
            config.admin.whitelist,
            config.admin.op_permission_level,
        )?;
        let entities = EntityManager::with_game(players.clone(), world.clone(), game.clone());
        let block_ticks = BlockTickManager::new(world.clone(), players.clone(), entities.clone());
        block_ticks.redstone().set_game(game.clone());
        block_ticks.set_game(game.clone());
        Ok(Self {
            config: Arc::new(config),
            login,
            world,
            entities,
            block_ticks,
            players,
            game,
            admin,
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

        {
            let spawn = (self.config.world.spawn_x.floor() as i32 >> 4, self.config.world.spawn_z.floor() as i32 >> 4);
            let radius = self.config.play.view_distance.min(10);
            crate::chunkgen::spawn_pregen(self.world.clone(), crate::world::Dimension::Overworld, spawn, radius);
        }
        let game_tick = self.game.spawn_tick_task();
        let entity_tick = self.entities.spawn_tick_task();
        let block_tick = self.block_ticks.spawn_tick_task();
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
        let (conn_done_tx, mut conn_done_rx) = mpsc::channel::<()>(1);

        let console_ctx = CommandContext {
            config: self.config.clone(),
            world: self.world.clone(),
            players: self.players.clone(),
            entities: self.entities.clone(),
            game: self.game.clone(),
            admin: self.admin.clone(),
            shutdown: shutdown_tx.clone(),
        };
        spawn_console_task(console_ctx);

        loop {
            tokio::select! {
                signal = signal::ctrl_c() => {
                    match signal {
                        Ok(()) => info!("shutdown requested"),
                        Err(error) => warn!(%error, "could not listen for shutdown signal"),
                    }
                    let _ = shutdown_tx.send(true);
                    break;
                }
                changed = shutdown_rx.changed() => {
                    if changed.is_ok() && *shutdown_rx.borrow() {
                        info!("shutdown requested");
                        break;
                    }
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
                            let players = self.players.clone();
                            let entities = self.entities.clone();
                            let game = self.game.clone();
                            let admin = self.admin.clone();
                            let shutdown = shutdown_tx.clone();
                            let done_guard = conn_done_tx.clone();
                            tokio::spawn(async move {
                                let _permit = permit;
                                let _done_guard = done_guard;
                                if let Err(error) = connection::handle(
                                    stream,
                                    config,
                                    login,
                                    world,
                                    players,
                                    entities,
                                    game,
                                    admin,
                                    shutdown,
                                    peer.ip(),
                                )
                                .await
                                {
                                    debug!(%peer, %error, "connection closed");
                                }
                            });
                        }
                        Err(error) => warn!(%error, "could not accept connection"),
                    }
                }
            }
        }

        drop(conn_done_tx);
        if tokio::time::timeout(Duration::from_secs(5), conn_done_rx.recv())
            .await
            .is_err()
        {
            warn!("timed out waiting for active connections to save during shutdown");
        }
        game_tick.abort();
        entity_tick.abort();
        block_tick.abort();
        if let Err(error) = self.entities.save() {
            warn!(%error, "could not save entities");
        }
        if let Err(error) = self.game.save() {
            warn!(%error, "could not save level state");
        }
        Ok(())
    }
}

fn spawn_console_task(ctx: CommandContext) {
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    let _ = std::thread::Builder::new()
        .name("console-stdin".to_owned())
        .spawn(move || {
            let stdin = io::stdin();
            for line in stdin.lock().lines() {
                match line {
                    Ok(line) => {
                        if tx.send(line).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        });
    tokio::spawn(async move {
        while let Some(line) = rx.recv().await {
            commands::execute(&ctx, &CommandSender::Console, &line).await;
        }
    });
}

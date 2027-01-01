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
    #[error("failed to restore world data: {0}")]
    EntityStore(#[from] io::Error),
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
        let world = Arc::new(World::open_seeded(config.world.clone(), config.game.seed)?);
        // Reject a damaged store before players can deposit items that won't persist.
        use crate::world::Dimension;
        for dim in [Dimension::Overworld, Dimension::Nether, Dimension::End] {
            crate::container::ChestStore::ensure_available(&world.dim_root(dim))?;
        }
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
        let entities = EntityManager::try_with_game(players.clone(), world.clone(), game.clone())?;
        let block_ticks = BlockTickManager::with_simulation_distance(
            world.clone(),
            players.clone(),
            entities.clone(),
            config.play.simulation_distance,
        );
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
            let state = self.world.spawn_state();
            let spawn = (state.x.floor() as i32 >> 4, state.z.floor() as i32 >> 4);
            let radius = self.config.play.view_distance.min(10);
            crate::chunkgen::spawn_pregen(self.world.clone(), crate::world::Dimension::Overworld, spawn, radius);
        }
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
        let game_tick = self.game.spawn_tick_task_until(shutdown_rx.clone());
        let entity_tick = self.entities.spawn_tick_task_until(shutdown_rx.clone());
        let block_tick = self.block_ticks.spawn_tick_task_until(shutdown_rx.clone());
        let game = self.game.clone();
        let entities = self.entities.clone();
        let autosave = crate::schedule::periodic(
            shutdown_rx.clone(),
            Duration::from_secs(60),
            false,
            move || {
                let (game, entities) = (game.clone(), entities.clone());
                async move {
                    if let Err(error) = save_state(game, entities).await {
                        warn!(%error, "autosave failed");
                    }
                }
            },
        );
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
        // Aborting the async wrappers would leave blocking workers running
        // concurrently with the final save.
        for task in [game_tick, entity_tick, block_tick, autosave] {
            if let Err(error) = task.await {
                warn!(%error, "background task failed during shutdown");
            }
        }
        save_state(self.game, self.entities).await
    }
}

pub(crate) async fn save_state(game: Arc<GameState>, entities: Arc<EntityManager>) -> io::Result<()> {
    tokio::task::spawn_blocking(move || {
        // Always attempt both stores, even when one fails.
        let level = game.save().inspect_err(|error| warn!(%error, "could not save level state"));
        let mobs = entities.save().inspect_err(|error| warn!(%error, "could not save entities"));
        level.and(mobs)
    })
    .await
    .map_err(io::Error::other)?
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

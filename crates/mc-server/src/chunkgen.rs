//! Parallel chunk generation: a global concurrency limit (one slot per core) shared by every
//! connection and by the background pre-generation of the spawn area.

use std::sync::{Arc, OnceLock};

use tokio::sync::{Semaphore, mpsc};

use crate::world::{Dimension, World, WorldError};

/// Number of chunks generated at the same time.
pub fn workers() -> usize {
    std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(2, 32)
}

fn slots() -> &'static Arc<Semaphore> {
    static S: OnceLock<Arc<Semaphore>> = OnceLock::new();
    S.get_or_init(|| Arc::new(Semaphore::new(workers())))
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Chunk packets being generated in parallel, delivered in completion order.
pub struct ChunkStream {
    rx: mpsc::Receiver<(i32, i32, Result<Vec<u8>, WorldError>)>,
    remaining: usize,
    _producer: AbortOnDrop,
}

impl ChunkStream {
    /// Starts generating `chunks` (passed in priority order, nearest first) on the worker slots.
    pub fn start(world: &Arc<World>, dim: Dimension, chunks: Vec<(i32, i32)>) -> Self {
        let remaining = chunks.len();
        let (tx, rx) = mpsc::channel(workers());
        let world = world.clone();
        let producer = tokio::spawn(async move {
            for (x, z) in chunks {
                // A slow socket must not hold global generation slots or queue
                // an entire view distance of uncompressed packets in memory.
                let Ok(output) = tx.clone().reserve_owned().await else { return };
                let Ok(permit) = slots().clone().acquire_owned().await else { return };
                if tx.is_closed() {
                    return;
                }
                let world = world.clone();
                tokio::spawn(async move {
                    let packet = world.chunk_packet_in(dim, x, z).await;
                    drop(permit);
                    output.send((x, z, packet));
                });
            }
        });
        Self { rx, remaining, _producer: AbortOnDrop(producer) }
    }

    /// The next finished chunk, `None` once all were delivered.
    pub async fn next(&mut self) -> Option<(i32, i32, Result<Vec<u8>, WorldError>)> {
        if self.remaining == 0 {
            return None;
        }
        let item = self.rx.recv().await?;
        self.remaining -= 1;
        Some(item)
    }
}

/// Warms the generation caches of the square of `radius` chunks around `(cx, cz)` in the
/// background (nearest first) so the first player does not wait for it.
pub fn spawn_pregen(world: Arc<World>, dim: Dimension, center: (i32, i32), radius: u8) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let start = std::time::Instant::now();
        let chunks = crate::terrain::chunk_area(center.0, center.1, radius);
        let count = chunks.len();
        let mut tasks = Vec::new();
        for (x, z) in chunks {
            let Ok(permit) = slots().clone().acquire_owned().await else { return };
            let world = world.clone();
            tasks.push(tokio::spawn(async move {
                let _ = world.chunk_packet_in(dim, x, z).await;
                drop(permit);
            }));
        }
        for t in tasks {
            let _ = t.await;
        }
        tracing::info!(count, elapsed_ms = start.elapsed().as_millis() as u64, "spawn area pre-generated");
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::WorldConfig;

    fn temp_world() -> Arc<World> {
        let dir = std::env::temp_dir().join(format!("rustmc-gen-{}", rand::random::<u64>()));
        Arc::new(World::open(WorldConfig { path: dir, ..WorldConfig::default() }).unwrap())
    }

    #[tokio::test]
    async fn stream_drains_past_the_buffer_limit() {
        let world = temp_world();
        let count = workers() + 3;
        let mut stream = ChunkStream::start(&world, Dimension::Overworld, vec![(0, 0); count]);
        assert_eq!(stream.rx.max_capacity(), workers());
        for _ in 0..count {
            let (x, z, packet) = stream.next().await.unwrap();
            assert_eq!((x, z), (0, 0));
            assert!(!packet.unwrap().is_empty());
        }
        assert!(stream.next().await.is_none());
    }

    /// Cold generation of the 17x17 spawn area (`THREADS=n cargo test --release -- --ignored
    /// --nocapture bench_spawn_area`).
    #[test]
    #[ignore]
    fn bench_spawn_area() {
        let threads: usize = std::env::var("THREADS").ok().and_then(|v| v.parse().ok()).unwrap_or(1);
        let world = temp_world();
        let chunks = crate::terrain::chunk_area(0, 0, 8);
        let queue = std::sync::Mutex::new(chunks.into_iter());
        let start = std::time::Instant::now();
        std::thread::scope(|s| {
            for _ in 0..threads {
                s.spawn(|| {
                    while let Some((x, z)) = { let next = queue.lock().unwrap().next(); next } {
                        world.chunk_packet_sync_in(Dimension::Overworld, x, z).unwrap();
                    }
                });
            }
        });
        eprintln!("spawn area 17x17 with {threads} thread(s): {:?}", start.elapsed());
    }

    /// Generation is a pure function of the seed: chunks generated concurrently from a cold
    /// cache equal the ones generated serially afterwards (after the caches were rebuilt).
    #[test]
    fn parallel_generation_is_deterministic() {
        let chunks: Vec<(i32, i32)> = (0..6).flat_map(|x| (0..3).map(move |z| (x + 300, z + 300))).collect();
        let first: Vec<_> = {
            let queue = std::sync::Mutex::new(chunks.clone().into_iter().enumerate());
            let out = std::sync::Mutex::new(vec![Vec::new(); chunks.len()]);
            std::thread::scope(|s| {
                for _ in 0..4 {
                    s.spawn(|| {
                        while let Some((i, (x, z))) = { let next = queue.lock().unwrap().next(); next } {
                            out.lock().unwrap()[i] = crate::terrain::chunk_blocks_copy(x, z);
                        }
                    });
                }
            });
            out.into_inner().unwrap()
        };
        for (i, (x, z)) in chunks.iter().enumerate() {
            assert!(first[i] == crate::terrain::chunk_blocks_copy(*x, *z), "chunk {x} {z}");
            // Cold regeneration bypassing every cache.
            assert!(first[i] == crate::terrain::generate_uncached(*x, *z), "uncached chunk {x} {z}");
        }
    }
}

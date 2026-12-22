use std::{
  collections::BTreeMap,
  fs,
  ops::Bound,
  path::{Path, PathBuf},
  sync::{
    Arc, Mutex, MutexGuard, PoisonError,
    mpsc::{self, Receiver, Sender, TryRecvError},
  },
  thread,
  time::{Duration, Instant, SystemTime},
};

use anyhow::Result;
use player_protocol::{LibraryStatus, Track};
use serde::{Deserialize, Serialize};

use crate::{media::read_track, paths::write_atomic};

const PAGE: usize = 2_000;
const PUBLISH_INTERVAL: Duration = Duration::from_secs(2);

/// Tags of every track in the queue and playlists, read in the background.
pub struct Library {
  jobs: Sender<Vec<PathBuf>>,
  shared: Arc<Mutex<Shared>>,
}

#[derive(Default)]
struct Shared {
  status: LibraryStatus,
  tracks: BTreeMap<PathBuf, Entry>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Entry {
  size: u64,
  modified: Option<SystemTime>,
  track: Track,
}

impl Library {
  pub fn start(cache: &Path) -> Self {
    let storage = cache.join("library.json");
    let tracks = fs::read(&storage)
      .ok()
      .and_then(|data| serde_json::from_slice(&data).ok())
      .unwrap_or_default();
    let shared = Arc::new(Mutex::new(Shared {
      status: LibraryStatus::default(),
      tracks,
    }));
    let (jobs, requests) = mpsc::channel();
    let worker = Arc::clone(&shared);
    thread::spawn(move || index(&requests, &worker, &storage));
    Self { jobs, shared }
  }

  /// Indexes these tracks and forgets every other one.
  pub fn sync(&self, paths: Vec<PathBuf>) {
    let _ = self.jobs.send(paths);
  }

  pub fn status(&self) -> LibraryStatus {
    lock(&self.shared).status
  }

  pub fn page(&self, after: Option<PathBuf>) -> (Vec<Track>, bool) {
    let shared = lock(&self.shared);
    let start = after.map_or(Bound::Unbounded, Bound::Excluded);
    let mut entries = shared.tracks.range((start, Bound::Unbounded));
    let tracks = entries
      .by_ref()
      .take(PAGE)
      .map(|(_, entry)| entry.track.clone())
      .collect();
    (tracks, entries.next().is_some())
  }
}

fn lock(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
  shared.lock().unwrap_or_else(PoisonError::into_inner)
}

fn index(requests: &Receiver<Vec<PathBuf>>, shared: &Mutex<Shared>, storage: &Path) {
  let mut next = requests.recv().ok();
  while let Some(mut paths) = next.take() {
    if let Some(latest) = requests.try_iter().last() {
      paths = latest;
    }
    paths.sort_unstable();
    paths.dedup();
    match scan(&paths, requests, shared) {
      // A newer list replaces this one. Finished tracks stay indexed.
      Scan::Replaced(latest) => next = Some(latest),
      Scan::Closed => return,
      Scan::Done(changed) => {
        if changed && let Err(error) = save(shared, storage) {
          eprintln!("library: {error:#}");
        }
        next = requests.recv().ok();
      }
    }
  }
}

enum Scan {
  Done(bool),
  Replaced(Vec<PathBuf>),
  Closed,
}

fn scan(paths: &[PathBuf], requests: &Receiver<Vec<PathBuf>>, shared: &Mutex<Shared>) -> Scan {
  let before = lock(shared).tracks.len();
  let mut stale = Vec::new();
  for path in paths {
    let Ok(metadata) = fs::metadata(path) else {
      // Keep known tags while a drive is not mounted.
      continue;
    };
    let (size, modified) = (metadata.len(), metadata.modified().ok());
    let current = lock(shared)
      .tracks
      .get(path)
      .is_some_and(|entry| entry.size == size && entry.modified == modified);
    if !current {
      stale.push((path, size, modified));
    }
  }
  let removed = {
    let mut shared = lock(shared);
    shared
      .tracks
      .retain(|path, _| paths.binary_search(path).is_ok());
    let removed = shared.tracks.len() != before;
    if removed || !stale.is_empty() || shared.status.revision == 0 {
      shared.status.revision += 1;
    }
    shared.status.pending = stale.len();
    removed
  };
  let changed = removed || !stale.is_empty();
  let mut batch = Vec::new();
  let mut published = Instant::now();
  let mut pending = stale.len();
  for (path, size, modified) in stale {
    match requests.try_recv() {
      Ok(latest) => {
        publish(shared, &mut batch, pending);
        return Scan::Replaced(latest);
      }
      Err(TryRecvError::Disconnected) => return Scan::Closed,
      Err(TryRecvError::Empty) => {}
    }
    batch.push(Entry {
      size,
      modified,
      track: read_track(path),
    });
    pending -= 1;
    if pending == 0 || published.elapsed() >= PUBLISH_INTERVAL {
      publish(shared, &mut batch, pending);
      published = Instant::now();
    }
  }
  Scan::Done(changed)
}

fn publish(shared: &Mutex<Shared>, batch: &mut Vec<Entry>, pending: usize) {
  let mut shared = lock(shared);
  shared.tracks.extend(
    batch
      .drain(..)
      .map(|entry| (entry.track.path.clone(), entry)),
  );
  shared.status.revision += 1;
  shared.status.pending = pending;
}

fn save(shared: &Mutex<Shared>, storage: &Path) -> Result<()> {
  let data = serde_json::to_vec(&lock(shared).tracks)?;
  write_atomic(storage, &data)
}

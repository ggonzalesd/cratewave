use std::{
  collections::{BTreeMap, HashSet},
  fs, io,
  path::{Path, PathBuf},
  time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use player_core::{Effects, Equalizer, Filter, MAX_RATING, Queue, Repeat};
use player_protocol::{
  Command, EnqueueStats, Media, Playback, Response, Snapshot, TrackNavigation,
};

use crate::{
  engine::{Engine, Event},
  library::Library,
  media::{Analyzer, diagnose},
  paths::{executable_id, local_files, write_atomic},
};

const SKIP_NOTICE: Duration = Duration::from_secs(12);

pub struct Player {
  queue: Queue,
  engine: Engine,
  analyzer: Analyzer,
  storage: Option<PathBuf>,
  playback: Playback,
  duration: Option<f64>,
  media: Media,
  track_serial: u64,
  pending_seek: Option<f64>,
  engine_entry: Option<i64>,
  load_started: bool,
  error: Option<String>,
  error_expires: Option<Instant>,
  library: Option<Library>,
  broken: BTreeMap<PathBuf, String>,
  /// Unplayable tracks found since audio last played.
  failures: usize,
  direction: i16,
  saved_at: Instant,
  executable: Option<[u64; 2]>,
}

impl Player {
  pub fn new(storage: PathBuf, cache: PathBuf) -> Result<Self> {
    Self::with_engine(storage, cache, Engine::start()?)
  }

  pub(crate) fn with_engine(storage: PathBuf, cache: PathBuf, engine: Engine) -> Result<Self> {
    let mut queue: Queue = match fs::read(&storage) {
      Ok(data) => serde_json::from_slice(&data)
        .with_context(|| format!("cannot read saved state at {}", storage.display()))?,
      Err(error) if error.kind() == io::ErrorKind::NotFound => Queue::default(),
      Err(error) => return Err(error.into()),
    };
    queue.normalize();
    let library = Library::start(&cache);
    let mut player = Self::with_queue(queue, Some(storage), cache, engine)?;
    player.library = Some(library);
    player.sync_library();
    // Keep the saved place if the file is missing, since its drive may be mounted later.
    if let Some(index) = player.queue.current
      && let Err(error) = player.open(index, true, player.queue.position)
    {
      player.error = Some(error.to_string());
    }
    Ok(player)
  }

  pub fn direct(path: PathBuf, cache: PathBuf) -> Result<Self> {
    let mut queue = Queue::default();
    queue.append(vec![path]);
    let mut player = Self::with_queue(queue, None, cache, Engine::start()?)?;
    player.open(0, false, 0.0)?;
    Ok(player)
  }

  fn with_queue(
    queue: Queue,
    storage: Option<PathBuf>,
    cache: PathBuf,
    mut engine: Engine,
  ) -> Result<Self> {
    engine.property(c"volume", &queue.volume.to_string())?;
    engine.set_sound(queue.filter, queue.equalizer, queue.effects)?;
    Ok(Self {
      queue,
      engine,
      analyzer: Analyzer::start(cache),
      storage,
      playback: Playback::Stopped,
      duration: None,
      media: Media::default(),
      track_serial: 0,
      pending_seek: None,
      engine_entry: None,
      load_started: false,
      error: None,
      error_expires: None,
      library: None,
      broken: BTreeMap::new(),
      failures: 0,
      direction: 1,
      saved_at: Instant::now(),
      executable: executable_id(),
    })
  }

  pub fn snapshot(&self) -> Snapshot {
    Snapshot {
      playback: self.playback,
      tracks: self.queue.tracks.clone(),
      current: self.queue.current,
      track_serial: self.track_serial,
      position: self.queue.position,
      duration: self.duration,
      volume: self.queue.volume,
      filter: self.queue.filter,
      equalizer: self.queue.equalizer,
      effects: self.queue.effects,
      repeat: self.queue.repeat,
      shuffle: self.queue.shuffle,
      track_navigation: Some(TrackNavigation {
        next: self.queue.can_next(),
        previous: self.queue.can_previous(),
      }),
      playlists: self
        .queue
        .playlists
        .iter()
        .map(|(name, tracks)| (name.clone(), tracks.len()))
        .collect(),
      media: self.media.clone(),
      active_playlist: self.queue.active_playlist.clone(),
      ratings: self.queue.ratings.clone(),
      server_executable: self.executable,
      server_version: Some(env!("CARGO_PKG_VERSION").to_owned()),
      server_revision: option_env!("CRATEWAVE_BUILD_REVISION").map(str::to_owned),
      server_pid: Some(std::process::id()),
      library: self.library.as_ref().map(Library::status),
      broken: self.broken.clone(),
      error: self.error.clone(),
    }
  }

  pub fn library_page(&self, after: Option<PathBuf>) -> Response {
    let (tracks, more) = self
      .library
      .as_ref()
      .map_or_else(Default::default, |library| library.page(after));
    Response::Library { tracks, more }
  }

  fn set_sound(
    &mut self,
    filter: Filter,
    equalizer: Option<Equalizer>,
    effects: Effects,
  ) -> Result<()> {
    self.engine.set_sound(filter, equalizer, effects)?;
    self.queue.filter = filter;
    self.queue.equalizer = equalizer;
    self.queue.effects = effects;
    Ok(())
  }

  fn sync_library(&self) {
    if let Some(library) = &self.library {
      library.sync(
        self
          .queue
          .tracks
          .iter()
          .chain(self.queue.playlists.values().flatten())
          .cloned()
          .collect(),
      );
    }
  }

  pub fn handle(&mut self, command: Command) -> Result<Response> {
    if matches!(
      command,
      Command::Play
        | Command::Next
        | Command::Previous
        | Command::Skip { .. }
        | Command::Select { .. }
        | Command::Enqueue { .. }
        | Command::Load { .. }
    ) {
      self.failures = 0;
      self.direction = 1;
    }
    match command {
      Command::Play => self.resume()?,
      Command::Pause => {
        if self.playback != Playback::Stopped {
          self.pause(true)?;
        }
      }
      Command::Toggle if self.playback == Playback::Playing => self.pause(true)?,
      Command::Toggle => self.resume()?,
      Command::Stop => self.stop()?,
      Command::Next => {
        self.navigate(1, false, false)?;
      }
      Command::Previous => {
        self.navigate(-1, false, false)?;
      }
      Command::Skip { offset } => {
        self.navigate(offset, false, false)?;
      }
      Command::Seek { seconds } => self.seek(seconds)?,
      Command::SeekRelative { seconds } => self.seek(self.queue.position + seconds)?,
      Command::Enqueue { paths, play } => {
        let paths = local_files(paths)?;
        ensure!(!paths.is_empty(), "select at least one file");
        let first = self
          .queue
          .tracks
          .iter()
          .position(|path| path == &paths[0])
          .unwrap_or(self.queue.tracks.len());
        let additions = new_paths(&self.queue.tracks, &paths);
        let stats = EnqueueStats {
          added: additions.len(),
          duplicates: paths.len() - additions.len(),
        };
        if !additions.is_empty() {
          self.edit_tracks(|queue| {
            queue.append(additions);
            Ok(())
          })?;
        }
        if play {
          self.open(first, false, 0.0)?;
          self.save()?;
        }
        return Ok(Response::Ok {
          enqueue: Some(stats),
        });
      }
      Command::Select { index } => self.open(index, false, 0.0)?,
      Command::Remove { index } => {
        let was_current = self.queue.current == Some(index);
        let was_playing = self.playback == Playback::Playing;
        self.edit_tracks(|queue| {
          ensure!(queue.remove(index), "queue entry does not exist");
          Ok(())
        })?;
        if !was_current {
          return Ok(Response::OK);
        }
        self.stop()?;
        self.media = Media::default();
        self.duration = None;
        if !self.queue.tracks.is_empty() {
          let replacement = index.min(self.queue.tracks.len() - 1);
          self.open_or_skip(replacement, !was_playing, 0.0)?;
        }
      }
      Command::Move { from, to } => {
        return self
          .edit_tracks(|queue| {
            ensure!(queue.move_track(from, to), "queue entry does not exist");
            Ok(())
          })
          .map(|()| Response::OK);
      }
      Command::Volume { value } => {
        ensure!(
          (0.0..=100.0).contains(&value),
          "volume must be between 0 and 100"
        );
        self.engine.property(c"volume", &value.to_string())?;
        self.queue.volume = value;
      }
      Command::Filter { preset } => {
        self.set_sound(preset, None, self.queue.effects)?;
      }
      Command::Equalizer { gains } => {
        self.set_sound(Filter::Off, Some(gains), self.queue.effects)?;
      }
      Command::Effects { effects } => {
        self.set_sound(self.queue.filter, self.queue.equalizer, effects)?;
      }
      Command::Repeat { mode } => self.queue.repeat = mode,
      Command::Shuffle { enabled } => self.queue.set_shuffle(enabled),
      Command::Save { name } => {
        return self
          .save_playlist(name, self.queue.tracks.clone(), true)
          .map(|()| Response::OK);
      }
      Command::ImportPlaylist { name, paths } => {
        let paths = local_files(paths)?;
        ensure!(!paths.is_empty(), "select at least one file");
        return self
          .save_playlist(name, new_paths(&[], &paths), false)
          .map(|()| Response::OK);
      }
      Command::Load { name } => {
        let tracks = self
          .queue
          .playlists
          .get(&name)
          .context("playlist does not exist")?
          .clone();
        self.stop()?;
        self.queue.replace(tracks);
        self.queue.active_playlist = Some(name);
        self.media = Media::default();
        if !self.queue.tracks.is_empty() {
          self.open_or_skip(0, true, 0.0)?;
        }
      }
      Command::CopyToPlaylist { path, name } => {
        return self
          .edit_queue(|queue| {
            ensure!(
              queue.tracks.contains(&path),
              "track is no longer in the queue"
            );
            ensure!(
              queue.active_playlist.as_ref() != Some(&name),
              "choose another playlist"
            );
            let tracks = queue
              .playlists
              .get_mut(&name)
              .context("playlist does not exist")?;
            ensure!(!tracks.contains(&path), "track is already in {name}");
            tracks.push(path);
            Ok(())
          })
          .map(|()| Response::OK);
      }
      Command::SetRating { path, rating } => {
        ensure!(
          rating.is_none_or(|value| (1..=MAX_RATING).contains(&value)),
          "rating must be between 1 and {MAX_RATING}"
        );
        return self
          .edit_queue(|queue| {
            ensure!(
              queue.tracks.contains(&path),
              "track is no longer in the queue"
            );
            if let Some(value) = rating {
              queue.ratings.insert(path, value);
            } else {
              queue.ratings.remove(&path);
            }
            Ok(())
          })
          .map(|()| Response::OK);
      }
      Command::Delete { name } => {
        return self
          .edit_queue(|queue| {
            ensure!(
              queue.playlists.remove(&name).is_some(),
              "playlist does not exist"
            );
            if queue.active_playlist.as_ref() == Some(&name) {
              queue.active_playlist = None;
            }
            Ok(())
          })
          .map(|()| Response::OK);
      }
      Command::Status | Command::Subscribe | Command::Library { .. } | Command::Shutdown => {
        unreachable!("handled by the server")
      }
    }
    self.save().map(|()| Response::OK)
  }

  fn edit_tracks(&mut self, edit: impl FnOnce(&mut Queue) -> Result<()>) -> Result<()> {
    self.edit_queue(|queue| {
      edit(queue)?;
      queue.sync_active_playlist();
      Ok(())
    })
  }

  fn edit_queue(&mut self, edit: impl FnOnce(&mut Queue) -> Result<()>) -> Result<()> {
    let mut queue = self.queue.clone();
    edit(&mut queue)?;
    self.write_queue(&queue)?;
    self.queue = queue;
    self.saved_at = Instant::now();
    self.sync_library();
    Ok(())
  }

  fn save_playlist(&mut self, name: String, tracks: Vec<PathBuf>, active: bool) -> Result<()> {
    ensure!(!name.trim().is_empty(), "playlist name is empty");
    if !active {
      ensure!(
        !self.queue.playlists.contains_key(&name),
        "playlist already exists: {name}"
      );
    }
    let previous = self.queue.playlists.insert(name.clone(), tracks);
    let previous_active = self.queue.active_playlist.clone();
    if active {
      self.queue.active_playlist = Some(name.clone());
    }
    if let Err(error) = self.save() {
      match previous {
        Some(tracks) => self.queue.playlists.insert(name, tracks),
        None => self.queue.playlists.remove(&name),
      };
      self.queue.active_playlist = previous_active;
      return Err(error);
    }
    self.sync_library();
    Ok(())
  }

  pub fn tick(&mut self) -> Result<()> {
    if self
      .error_expires
      .is_some_and(|expires| Instant::now() >= expires)
    {
      self.error = None;
      self.error_expires = None;
    }
    while let Some(event) = self.engine.poll() {
      let result = match event {
        Event::Start(entry) => {
          self.load_started = Some(entry) == self.engine_entry;
          Ok(())
        }
        Event::Loaded if self.load_started => self.file_loaded(),
        Event::Position(value)
          if self.pending_seek.is_none() && self.playback != Playback::Stopped =>
        {
          self.queue.position = value;
          if value > 0.0 && self.playback == Playback::Playing {
            self.failures = 0;
          }
          Ok(())
        }
        Event::Duration(value) if self.load_started && value.is_finite() && value > 0.0 => {
          self.duration = Some(value);
          Ok(())
        }
        Event::Finished(entry) if Some(entry) == self.engine_entry => self.finish(),
        Event::Failed(entry, failure) if Some(entry) == self.engine_entry => {
          let paused = self.playback == Playback::Paused;
          self.stop()?;
          if failure.file
            && let Some(index) = self.queue.current
          {
            let reason = diagnose(&self.queue.tracks[index], &failure.message);
            self.skip_broken(index, reason, paused)?;
          } else {
            self.error = Some(format!("libmpv: {}", failure.message));
            self.error_expires = None;
          }
          self.save()
        }
        Event::Shutdown => bail!("libmpv shut down unexpectedly"),
        _ => Ok(()),
      };
      if let Err(error) = result {
        self.error = Some(error.to_string());
        self.error_expires = None;
      }
    }
    for (serial, media) in self.analyzer.results.try_iter() {
      if serial == self.track_serial && self.queue.current.is_some() {
        self.media = media;
      }
    }
    if self.playback == Playback::Playing && self.saved_at.elapsed() >= Duration::from_secs(3) {
      self.save()?;
    }
    Ok(())
  }

  pub fn save(&mut self) -> Result<()> {
    self.write_queue(&self.queue)?;
    self.saved_at = Instant::now();
    Ok(())
  }

  fn write_queue(&self, queue: &Queue) -> Result<()> {
    if let Some(storage) = &self.storage {
      write_atomic(storage, &serde_json::to_vec_pretty(queue)?)?;
    }
    Ok(())
  }

  fn open(&mut self, index: usize, paused: bool, position: f64) -> Result<()> {
    self.load_track(index, paused, position)?;
    self.queue.select(index);
    self.queue.position = position;
    Ok(())
  }

  fn load_track(&mut self, index: usize, paused: bool, position: f64) -> Result<()> {
    let path = self
      .queue
      .tracks
      .get(index)
      .context("queue entry does not exist")?
      .clone();
    if !path.is_file() {
      let reason = diagnose(&path, "it is not a file");
      let message = broken_message(&path, &reason);
      self.broken.insert(path, reason);
      bail!("{message}");
    }
    let path_text = path.to_str().context("path is not UTF-8")?;
    self
      .engine
      .property(c"pause", if paused { "yes" } else { "no" })?;
    self.engine_entry = Some(self.engine.open(path_text)?);
    self.playback = if paused {
      Playback::Paused
    } else {
      Playback::Playing
    };
    self.track_serial += 1;
    self.duration = None;
    self.media = Media::default();
    self.pending_seek = Some(position);
    self.load_started = false;
    self.error = None;
    self.error_expires = None;
    self.analyzer.request(self.track_serial, path);
    Ok(())
  }

  /// Moves through the queue, stepping over files that cannot be opened.
  fn navigate(&mut self, offset: i16, finished: bool, paused: bool) -> Result<bool> {
    let mut queue = self.queue.clone();
    let (mut offset, mut finished) = (offset, finished);
    self.direction = if offset < 0 { -1 } else { 1 };
    while self.failures <= queue.tracks.len() {
      let Some(index) = queue.navigate(offset, finished) else {
        if self.direction < 0 && self.playback == Playback::Stopped {
          // Every earlier track is broken. Return to the ones that were playing.
          self.direction = 1;
          offset = 1;
          continue;
        }
        break;
      };
      let notice = self.error.take().filter(|_| self.failures > 0);
      match self.load_track(index, paused, 0.0) {
        Ok(()) => {
          self.queue = queue;
          if notice.is_some() {
            self.error = notice;
            self.error_expires = Some(Instant::now() + SKIP_NOTICE);
          }
          return Ok(true);
        }
        Err(error) => {
          let path = &queue.tracks[index];
          let Some(reason) = self.broken.get(path).cloned() else {
            return Err(error);
          };
          self.report_broken(path, &reason);
        }
      }
      offset = self.direction;
      finished = false;
    }
    Ok(false)
  }

  /// Opens a track, or the closest playable one after it.
  fn open_or_skip(&mut self, index: usize, paused: bool, position: f64) -> Result<()> {
    let Err(error) = self.open(index, paused, position) else {
      return Ok(());
    };
    let Some(reason) = self.broken.get(&self.queue.tracks[index]).cloned() else {
      self.error = Some(error.to_string());
      self.error_expires = None;
      return Ok(());
    };
    self.queue.select(index);
    self.direction = 1;
    self.skip_broken(index, reason, paused)?;
    if self.playback == Playback::Stopped {
      self.queue.position = position;
    }
    Ok(())
  }

  /// Records why a track failed and moves on in the direction the user was going.
  fn skip_broken(&mut self, index: usize, reason: String, paused: bool) -> Result<()> {
    let path = self.queue.tracks[index].clone();
    self.report_broken(&path, &reason);
    self.broken.insert(path, reason);
    if !self.navigate(self.direction, false, paused)? {
      // Nothing is playing, so this message stays until the next track opens.
      self.error_expires = None;
    }
    Ok(())
  }

  fn report_broken(&mut self, path: &Path, reason: &str) {
    self.failures += 1;
    let message = broken_message(path, reason);
    if self.storage.is_some() {
      eprintln!("skipped {}: {reason}", path.display());
    }
    self.error = Some(match self.failures {
      1 if self.storage.is_none() => message,
      1 => format!("Skipped {message}"),
      count => format!("Skipped {count} files · {message}"),
    });
    self.error_expires = Some(Instant::now() + SKIP_NOTICE);
  }

  fn file_loaded(&mut self) -> Result<()> {
    if let Some(path) = self
      .queue
      .current
      .and_then(|index| self.queue.tracks.get(index))
    {
      self.broken.remove(path);
    }
    if let Some(position) = self.pending_seek.take()
      && position > 0.0
    {
      self.seek(position)?;
    }
    Ok(())
  }

  fn pause(&mut self, paused: bool) -> Result<()> {
    self
      .engine
      .property(c"pause", if paused { "yes" } else { "no" })?;
    self.playback = if paused {
      Playback::Paused
    } else {
      Playback::Playing
    };
    Ok(())
  }

  fn resume(&mut self) -> Result<()> {
    if self.playback == Playback::Stopped {
      if !self.queue.tracks.is_empty() {
        self.open_or_skip(self.queue.current.unwrap_or(0), false, self.queue.position)?;
      }
    } else {
      self.pause(false)?;
    }
    Ok(())
  }

  fn seek(&mut self, position: f64) -> Result<()> {
    ensure!(position.is_finite(), "position must be finite");
    ensure!(
      self.playback != Playback::Stopped,
      "select a playing or paused track"
    );
    let position = position.max(0.0).min(self.duration.unwrap_or(f64::MAX));
    if self.pending_seek.is_some() {
      self.pending_seek = Some(position);
    } else {
      self
        .engine
        .command(&["seek", &position.to_string(), "absolute+exact"])?;
    }
    self.queue.position = position;
    Ok(())
  }

  fn stop(&mut self) -> Result<()> {
    if self.playback != Playback::Stopped {
      self.engine.command(&["stop"])?;
    }
    self.playback = Playback::Stopped;
    self.queue.position = 0.0;
    self.pending_seek = None;
    self.engine_entry = None;
    self.load_started = false;
    Ok(())
  }

  fn finish(&mut self) -> Result<()> {
    self.playback = Playback::Stopped;
    self.queue.position = 0.0;
    self.pending_seek = None;
    self.engine_entry = None;
    self.load_started = false;
    self.direction = 1;
    if !self.navigate(1, true, false)? && self.queue.repeat == Repeat::Off {
      self.duration = None;
    }
    self.save()
  }
}

pub fn title(media: &Media, path: &Path) -> String {
  media.title.clone().unwrap_or_else(|| {
    path
      .file_stem()
      .and_then(|name| name.to_str())
      .unwrap_or("Unknown track")
      .to_owned()
  })
}

fn broken_message(path: &Path, reason: &str) -> String {
  let name = path.file_name().unwrap_or(path.as_os_str());
  format!("{}: {reason}", name.to_string_lossy())
}

fn new_paths(existing: &[PathBuf], incoming: &[PathBuf]) -> Vec<PathBuf> {
  let mut seen: HashSet<_> = existing.iter().collect();
  incoming
    .iter()
    .filter(|path| seen.insert(path))
    .cloned()
    .collect()
}

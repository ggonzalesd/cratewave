use std::{collections::HashMap, path::PathBuf};

use anyhow::Result;
use player_core::Repeat;
use player_protocol::{Command, Playback, Snapshot};
use url::Url;
use zbus::{
  blocking::{Connection, connection::Builder},
  fdo,
  zvariant::{ObjectPath, Value},
};

use crate::{ipc, player::title};

const NAME: &str = "org.mpris.MediaPlayer2.music";
const PATH: &str = "/org/mpris/MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";
const NO_TRACK: &str = "/org/mpris/MediaPlayer2/TrackList/NoTrack";

struct Root(PathBuf);
struct Player(PathBuf);

fn failed(error: impl std::fmt::Display) -> fdo::Error {
  fdo::Error::Failed(error.to_string())
}

#[zbus::interface(name = "org.mpris.MediaPlayer2")]
impl Root {
  fn raise(&self) -> fdo::Result<()> {
    Err(fdo::Error::NotSupported(
      "open Cratewave from a terminal".to_owned(),
    ))
  }

  fn quit(&self) -> fdo::Result<()> {
    ipc::send(&self.0, Command::Shutdown)
      .map(|_| ())
      .map_err(failed)
  }

  #[zbus(property)]
  fn can_quit(&self) -> bool {
    true
  }

  #[zbus(property)]
  fn can_raise(&self) -> bool {
    false
  }

  #[zbus(property)]
  fn has_track_list(&self) -> bool {
    false
  }

  #[zbus(property)]
  fn identity(&self) -> &str {
    "Cratewave"
  }

  #[zbus(property, name = "SupportedUriSchemes")]
  fn supported_uri_schemes(&self) -> Vec<&str> {
    vec!["file"]
  }

  #[zbus(property)]
  fn supported_mime_types(&self) -> Vec<&str> {
    vec![
      "audio/mpeg",
      "audio/flac",
      "audio/ogg",
      "audio/opus",
      "audio/wav",
      "audio/mp4",
      "audio/aac",
      "video/x-msvideo",
      "video/x-matroska",
    ]
  }
}

impl Player {
  fn send(&self, command: Command) -> fdo::Result<()> {
    ipc::send(&self.0, command).map(|_| ()).map_err(failed)
  }

  fn state(&self) -> fdo::Result<Snapshot> {
    ipc::status(&self.0).map_err(failed)
  }
}

#[zbus::interface(name = "org.mpris.MediaPlayer2.Player")]
impl Player {
  #[zbus(signal)]
  async fn seeked(
    emitter: &zbus::object_server::SignalEmitter<'_>,
    position: i64,
  ) -> zbus::Result<()>;

  fn play(&self) -> fdo::Result<()> {
    self.send(Command::Play)
  }
  fn pause(&self) -> fdo::Result<()> {
    self.send(Command::Pause)
  }
  fn play_pause(&self) -> fdo::Result<()> {
    self.send(Command::Toggle)
  }
  fn stop(&self) -> fdo::Result<()> {
    self.send(Command::Stop)
  }
  fn next(&self) -> fdo::Result<()> {
    self.send(Command::Next)
  }
  fn previous(&self) -> fdo::Result<()> {
    self.send(Command::Previous)
  }

  fn seek(&self, offset: i64) -> fdo::Result<()> {
    self.send(Command::SeekRelative {
      seconds: offset as f64 / 1_000_000.0,
    })
  }

  fn set_position(&self, track_id: ObjectPath<'_>, position: i64) -> fdo::Result<()> {
    let state = self.state()?;
    if state.current.is_some()
      && track_id == track_path(&state)
      && position >= 0
      && state
        .duration
        .is_none_or(|duration| position <= micros(duration))
    {
      self.send(Command::Seek {
        seconds: position as f64 / 1_000_000.0,
      })?;
    }
    Ok(())
  }

  #[zbus(name = "OpenUri")]
  fn open_uri(&self, uri: &str) -> fdo::Result<()> {
    let path = Url::parse(uri)
      .ok()
      .and_then(|url| url.to_file_path().ok())
      .ok_or_else(|| fdo::Error::InvalidArgs("expected a local file URI".to_owned()))?;
    self.send(Command::Enqueue {
      paths: vec![path],
      play: true,
    })
  }

  #[zbus(property)]
  fn playback_status(&self) -> fdo::Result<&str> {
    Ok(status(self.state()?.playback))
  }

  #[zbus(property)]
  fn loop_status(&self) -> fdo::Result<&str> {
    Ok(repeat(self.state()?.repeat))
  }

  #[zbus(property)]
  fn set_loop_status(&self, status: &str) -> fdo::Result<()> {
    let mode = match status {
      "None" => Repeat::Off,
      "Track" => Repeat::Track,
      "Playlist" => Repeat::Queue,
      _ => return Err(fdo::Error::InvalidArgs("unknown loop mode".to_owned())),
    };
    self.send(Command::Repeat { mode })
  }

  #[zbus(property)]
  fn rate(&self) -> f64 {
    1.0
  }

  #[zbus(property)]
  fn set_rate(&self, rate: f64) -> fdo::Result<()> {
    match rate {
      0.0 => self.pause(),
      1.0 => Ok(()),
      _ => Err(fdo::Error::InvalidArgs(
        "this player supports only rate 1.0".to_owned(),
      )),
    }
  }

  #[zbus(property)]
  fn minimum_rate(&self) -> f64 {
    1.0
  }

  #[zbus(property)]
  fn maximum_rate(&self) -> f64 {
    1.0
  }

  #[zbus(property)]
  fn shuffle(&self) -> fdo::Result<bool> {
    Ok(self.state()?.shuffle)
  }

  #[zbus(property)]
  fn set_shuffle(&self, enabled: bool) -> fdo::Result<()> {
    self.send(Command::Shuffle { enabled })
  }

  #[zbus(property)]
  fn metadata(&self) -> fdo::Result<HashMap<&'static str, Value<'static>>> {
    Ok(metadata(&self.state()?))
  }

  #[zbus(property)]
  fn volume(&self) -> fdo::Result<f64> {
    Ok(self.state()?.volume / 100.0)
  }

  #[zbus(property)]
  fn set_volume(&self, volume: f64) -> fdo::Result<()> {
    self.send(Command::Volume {
      value: volume.clamp(0.0, 1.0) * 100.0,
    })
  }

  #[zbus(property(emits_changed_signal = "false"))]
  fn position(&self) -> fdo::Result<i64> {
    Ok(micros(self.state()?.position))
  }

  #[zbus(property)]
  fn can_go_next(&self) -> fdo::Result<bool> {
    Ok(can_next(&self.state()?))
  }

  #[zbus(property)]
  fn can_go_previous(&self) -> fdo::Result<bool> {
    Ok(can_previous(&self.state()?))
  }

  #[zbus(property)]
  fn can_play(&self) -> fdo::Result<bool> {
    Ok(!self.state()?.tracks.is_empty())
  }

  #[zbus(property)]
  fn can_pause(&self) -> fdo::Result<bool> {
    Ok(self.state()?.playback != Playback::Stopped)
  }

  #[zbus(property)]
  fn can_seek(&self) -> fdo::Result<bool> {
    Ok(can_seek(&self.state()?))
  }

  #[zbus(property)]
  fn can_control(&self) -> bool {
    true
  }
}

pub struct Service {
  connection: Connection,
  previous: Option<Snapshot>,
}

impl Service {
  pub fn start(socket: PathBuf) -> Result<Self> {
    let connection = Builder::session()?
      .name(NAME)?
      .serve_at(PATH, Root(socket.clone()))?
      .serve_at(PATH, Player(socket))?
      .build()?;
    Ok(Self {
      connection,
      previous: None,
    })
  }

  pub fn seeked(&self, position: f64) {
    if let Err(error) =
      self
        .connection
        .emit_signal(None::<&str>, PATH, PLAYER, "Seeked", &micros(position))
    {
      eprintln!("MPRIS Seeked: {error}");
    }
  }

  pub fn publish(&mut self, state: Snapshot) {
    let mut changes = HashMap::new();
    if let Some(previous) = &self.previous {
      if previous.playback != state.playback {
        changes.insert("PlaybackStatus", Value::from(status(state.playback)));
        changes.insert("CanPause", Value::from(state.playback != Playback::Stopped));
      }
      if previous.repeat != state.repeat {
        changes.insert("LoopStatus", Value::from(repeat(state.repeat)));
      }
      if previous.shuffle != state.shuffle {
        changes.insert("Shuffle", Value::from(state.shuffle));
      }
      if previous.volume != state.volume {
        changes.insert("Volume", Value::from(state.volume / 100.0));
      }
      if previous.track_serial != state.track_serial
        || previous.current != state.current
        || previous.duration != state.duration
        || previous.media != state.media
      {
        changes.insert("Metadata", Value::from(metadata(&state)));
      }
      if can_next(previous) != can_next(&state) {
        changes.insert("CanGoNext", Value::from(can_next(&state)));
      }
      if can_previous(previous) != can_previous(&state) {
        changes.insert("CanGoPrevious", Value::from(can_previous(&state)));
      }
      if previous.tracks.is_empty() != state.tracks.is_empty() {
        changes.insert("CanPlay", Value::from(!state.tracks.is_empty()));
      }
      if can_seek(previous) != can_seek(&state) {
        changes.insert("CanSeek", Value::from(can_seek(&state)));
      }
    }
    if !changes.is_empty()
      && let Err(error) = self.connection.emit_signal(
        None::<&str>,
        PATH,
        "org.freedesktop.DBus.Properties",
        "PropertiesChanged",
        &(PLAYER, changes, Vec::<&str>::new()),
      )
    {
      eprintln!("MPRIS PropertiesChanged: {error}");
    }
    self.previous = Some(state);
  }
}

fn micros(seconds: f64) -> i64 {
  (seconds * 1_000_000.0).round() as i64
}

fn status(playback: Playback) -> &'static str {
  match playback {
    Playback::Playing => "Playing",
    Playback::Paused => "Paused",
    Playback::Stopped => "Stopped",
  }
}

fn repeat(mode: Repeat) -> &'static str {
  match mode {
    Repeat::Off => "None",
    Repeat::Track => "Track",
    Repeat::Queue => "Playlist",
  }
}

fn can_next(state: &Snapshot) -> bool {
  if let Some(navigation) = state.track_navigation {
    return navigation.next;
  }
  state.current.is_some_and(|index| {
    index + 1 < state.tracks.len()
      || state.repeat == Repeat::Queue
      || (state.shuffle && state.tracks.len() > 1)
  })
}

fn can_previous(state: &Snapshot) -> bool {
  state.track_navigation.map_or_else(
    || state.current.is_some_and(|index| index > 0),
    |navigation| navigation.previous,
  )
}

fn can_seek(state: &Snapshot) -> bool {
  state.playback != Playback::Stopped && state.duration.is_some()
}

fn track_path(state: &Snapshot) -> ObjectPath<'static> {
  if state.current.is_some() {
    ObjectPath::try_from(format!("{PATH}/Track/{}", state.track_serial)).expect("valid track path")
  } else {
    ObjectPath::from_static_str_unchecked(NO_TRACK)
  }
}

fn metadata(state: &Snapshot) -> HashMap<&'static str, Value<'static>> {
  let mut metadata = HashMap::from([("mpris:trackid", Value::from(track_path(state)))]);
  if let Some(path) = state.current.and_then(|index| state.tracks.get(index)) {
    metadata.insert("xesam:title", Value::from(title(&state.media, path)));
    if let Ok(url) = Url::from_file_path(path) {
      metadata.insert("xesam:url", Value::from(url.to_string()));
    }
    if let Some(length) = state.duration {
      metadata.insert("mpris:length", Value::from(micros(length)));
    }
    if let Some(artist) = &state.media.artist {
      metadata.insert("xesam:artist", Value::from(vec![artist.clone()]));
    }
    if let Some(album) = &state.media.album {
      metadata.insert("xesam:album", Value::from(album.clone()));
    }
    if let Some(path) = &state.media.cover
      && let Ok(url) = Url::from_file_path(path)
    {
      metadata.insert("mpris:artUrl", Value::from(url.to_string()));
    }
  }
  metadata
}

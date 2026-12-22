#![forbid(unsafe_code)]

use std::{collections::BTreeMap, path::PathBuf};

use player_core::{Effects, Equalizer, Filter, Repeat};
use serde::{Deserialize, Serialize};

pub const VERSION: u16 = 1;

#[derive(Debug, Serialize, Deserialize)]
pub struct Request {
  pub version: u16,
  pub command: Command,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Command {
  Status,
  Subscribe,
  Play,
  Pause,
  Toggle,
  Stop,
  Next,
  Previous,
  Skip {
    offset: i16,
  },
  Seek {
    seconds: f64,
  },
  SeekRelative {
    seconds: f64,
  },
  Enqueue {
    paths: Vec<PathBuf>,
    play: bool,
  },
  Select {
    index: usize,
  },
  Remove {
    index: usize,
  },
  Move {
    from: usize,
    to: usize,
  },
  Volume {
    value: f64,
  },
  Filter {
    preset: Filter,
  },
  Equalizer {
    gains: Equalizer,
  },
  Effects {
    effects: Effects,
  },
  Repeat {
    mode: Repeat,
  },
  Shuffle {
    enabled: bool,
  },
  Save {
    name: String,
  },
  ImportPlaylist {
    name: String,
    paths: Vec<PathBuf>,
  },
  Load {
    name: String,
  },
  CopyToPlaylist {
    path: PathBuf,
    name: String,
  },
  SetRating {
    path: PathBuf,
    rating: Option<u8>,
  },
  Delete {
    name: String,
  },
  /// Lists indexed tracks in path order, starting after the given path.
  Library {
    after: Option<PathBuf>,
  },
  Shutdown,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Playback {
  #[default]
  Stopped,
  Paused,
  Playing,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Media {
  pub title: Option<String>,
  pub artist: Option<String>,
  pub album: Option<String>,
  pub cover: Option<PathBuf>,
  pub waveform: Vec<[i16; 2]>,
}

/// Tags of a track in the queue or in a playlist.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Track {
  pub path: PathBuf,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub title: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub artist: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub album: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub album_artist: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub disc: Option<u32>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub track: Option<u32>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub date: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub duration: Option<f64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryStatus {
  /// Changes whenever a client should request the library again.
  pub revision: u64,
  /// Tracks whose tags have not been read yet.
  pub pending: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackNavigation {
  pub next: bool,
  pub previous: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
  pub playback: Playback,
  pub tracks: Vec<PathBuf>,
  pub current: Option<usize>,
  pub track_serial: u64,
  pub position: f64,
  pub duration: Option<f64>,
  pub volume: f64,
  pub filter: Filter,
  #[serde(default)]
  pub equalizer: Option<Equalizer>,
  #[serde(default)]
  pub effects: Effects,
  pub repeat: Repeat,
  pub shuffle: bool,
  #[serde(default)]
  pub track_navigation: Option<TrackNavigation>,
  pub playlists: BTreeMap<String, usize>,
  #[serde(default)]
  pub active_playlist: Option<String>,
  #[serde(default)]
  pub ratings: BTreeMap<PathBuf, u8>,
  #[serde(default)]
  pub server_executable: Option<[u64; 2]>,
  #[serde(default)]
  pub server_version: Option<String>,
  #[serde(default)]
  pub server_revision: Option<String>,
  #[serde(default)]
  pub server_pid: Option<u32>,
  pub media: Media,
  #[serde(default)]
  pub library: Option<LibraryStatus>,
  /// Tracks that failed to play in this session, with the reason.
  #[serde(default)]
  pub broken: BTreeMap<PathBuf, String>,
  pub error: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct EnqueueStats {
  pub added: usize,
  pub duplicates: usize,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Response {
  State {
    state: Box<Snapshot>,
  },
  Ok {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    enqueue: Option<EnqueueStats>,
  },
  Library {
    tracks: Vec<Track>,
    more: bool,
  },
  Error {
    message: String,
  },
}

impl Response {
  pub const OK: Self = Self::Ok { enqueue: None };
}

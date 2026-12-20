#![forbid(unsafe_code)]

use std::{collections::BTreeMap, path::PathBuf};

use rand::{rng, seq::SliceRandom};
use serde::{Deserialize, Serialize};

pub const EQ_FREQUENCIES: [u16; 5] = [80, 250, 1_000, 4_000, 12_000];
pub const EQ_MAX_GAIN: i8 = 12;
pub const MAX_RATING: u8 = 5;
pub type Equalizer = [i8; EQ_FREQUENCIES.len()];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Filter {
  #[default]
  Off,
  Bass,
  Voice,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Repeat {
  #[default]
  Off,
  Track,
  Queue,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Queue {
  pub tracks: Vec<PathBuf>,
  pub current: Option<usize>,
  pub position: f64,
  pub volume: f64,
  pub filter: Filter,
  pub equalizer: Option<Equalizer>,
  pub repeat: Repeat,
  pub shuffle: bool,
  pub playlists: BTreeMap<String, Vec<PathBuf>>,
  pub active_playlist: Option<String>,
  pub ratings: BTreeMap<PathBuf, u8>,
  remaining: Vec<usize>,
}

impl Default for Queue {
  fn default() -> Self {
    Self {
      tracks: Vec::new(),
      current: None,
      position: 0.0,
      volume: 80.0,
      filter: Filter::Off,
      equalizer: None,
      repeat: Repeat::Off,
      shuffle: false,
      playlists: BTreeMap::new(),
      active_playlist: None,
      ratings: BTreeMap::new(),
      remaining: Vec::new(),
    }
  }
}

impl Queue {
  pub fn select(&mut self, index: usize) -> bool {
    if index >= self.tracks.len() {
      return false;
    }
    self.current = Some(index);
    self.position = 0.0;
    self.remaining.retain(|&entry| entry != index);
    true
  }

  pub fn next_index(&mut self, finished: bool) -> Option<usize> {
    let current = self.current?;
    if finished && self.repeat == Repeat::Track {
      return Some(current);
    }
    if self.shuffle {
      if self.remaining.is_empty() && self.repeat == Repeat::Queue {
        self.rebuild_shuffle();
        return self.remaining.last().copied().or(Some(current));
      }
      return self.remaining.last().copied();
    }
    if current + 1 < self.tracks.len() {
      Some(current + 1)
    } else {
      (self.repeat == Repeat::Queue).then_some(0)
    }
  }

  pub fn previous_index(&self) -> Option<usize> {
    self.current?.checked_sub(1)
  }

  pub fn append(&mut self, paths: Vec<PathBuf>) {
    let first = self.tracks.len();
    self.tracks.extend(paths);
    if self.shuffle {
      self.remaining.extend(first..self.tracks.len());
      self.remaining.shuffle(&mut rng());
    }
  }

  pub fn set_shuffle(&mut self, value: bool) {
    if value != self.shuffle {
      self.shuffle = value;
      self.rebuild_shuffle();
    }
  }

  pub fn remove(&mut self, index: usize) -> bool {
    if index >= self.tracks.len() {
      return false;
    }
    self.tracks.remove(index);
    self.remaining.retain_mut(|entry| {
      if *entry == index {
        return false;
      }
      if *entry > index {
        *entry -= 1;
      }
      true
    });
    self.current = match self.current {
      Some(current) if current == index => {
        self.position = 0.0;
        None
      }
      Some(current) if current > index => Some(current - 1),
      current => current,
    };
    true
  }

  pub fn move_track(&mut self, from: usize, to: usize) -> bool {
    if from >= self.tracks.len() || to >= self.tracks.len() {
      return false;
    }
    let track = self.tracks.remove(from);
    self.tracks.insert(to, track);
    let move_index = |index| match index {
      index if index == from => to,
      index if from < index && index <= to => index - 1,
      index if to <= index && index < from => index + 1,
      index => index,
    };
    self.current = self.current.map(move_index);
    self
      .remaining
      .iter_mut()
      .for_each(|index| *index = move_index(*index));
    true
  }

  pub fn replace(&mut self, tracks: Vec<PathBuf>) {
    self.tracks = tracks;
    self.current = None;
    self.position = 0.0;
    self.rebuild_shuffle();
  }

  pub fn sync_active_playlist(&mut self) {
    if let Some(name) = &self.active_playlist
      && let Some(tracks) = self.playlists.get_mut(name)
    {
      tracks.clone_from(&self.tracks);
    }
  }

  pub fn normalize(&mut self) {
    if self
      .active_playlist
      .as_ref()
      .is_some_and(|name| !self.playlists.contains_key(name))
    {
      self.active_playlist = None;
    }
    if self.current.is_some_and(|index| index >= self.tracks.len()) {
      self.current = None;
      self.position = 0.0;
    }
    self
      .remaining
      .retain(|index| *index < self.tracks.len() && Some(*index) != self.current);
  }

  fn rebuild_shuffle(&mut self) {
    self.remaining.clear();
    if self.shuffle {
      self
        .remaining
        .extend((0..self.tracks.len()).filter(|index| Some(*index) != self.current));
      self.remaining.shuffle(&mut rng());
    }
  }
}

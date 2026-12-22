#![forbid(unsafe_code)]

use std::{
  collections::{BTreeMap, VecDeque},
  ops::RangeInclusive,
  path::PathBuf,
};

use rand::{rng, seq::SliceRandom};
use serde::{Deserialize, Serialize};

pub const EQ_FREQUENCIES: [u16; 5] = [80, 250, 1_000, 4_000, 12_000];
pub const EQ_MAX_GAIN: i8 = 12;
pub const MAX_RATING: u8 = 5;
pub type Equalizer = [i8; EQ_FREQUENCIES.len()];
const SHUFFLE_HISTORY_LIMIT: usize = 512;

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
pub enum Space {
  Room,
  #[default]
  Hall,
  Cathedral,
}

/// Reverb and echo settings. A zero level turns that effect off.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Effects {
  /// Reverb level from 0 to 100 percent.
  pub reverb: u8,
  pub space: Space,
  /// Level of the first echo from 0 to 100 percent.
  pub echo: u8,
  /// Time between echoes in milliseconds.
  pub delay: u16,
  /// Level each echo keeps from the previous one, in percent.
  pub feedback: u8,
}

impl Effects {
  pub const DELAY: RangeInclusive<u16> = 50..=1_000;
  pub const MAX_FEEDBACK: u8 = 80;

  pub fn active(&self) -> bool {
    self.reverb > 0 || self.echo > 0
  }

  pub fn valid(&self) -> bool {
    self.reverb <= 100
      && self.echo <= 100
      && self.feedback <= Self::MAX_FEEDBACK
      && Self::DELAY.contains(&self.delay)
  }
}

impl Default for Effects {
  fn default() -> Self {
    Self {
      reverb: 0,
      space: Space::Hall,
      echo: 0,
      delay: 300,
      feedback: 40,
    }
  }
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
  pub effects: Effects,
  pub repeat: Repeat,
  pub shuffle: bool,
  pub playlists: BTreeMap<String, Vec<PathBuf>>,
  pub active_playlist: Option<String>,
  pub ratings: BTreeMap<PathBuf, u8>,
  remaining: Vec<usize>,
  shuffle_history: VecDeque<usize>,
  shuffle_forward: Vec<usize>,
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
      effects: Effects::default(),
      repeat: Repeat::Off,
      shuffle: false,
      playlists: BTreeMap::new(),
      active_playlist: None,
      ratings: BTreeMap::new(),
      remaining: Vec::new(),
      shuffle_history: VecDeque::new(),
      shuffle_forward: Vec::new(),
    }
  }
}

impl Queue {
  pub fn select(&mut self, index: usize) -> bool {
    if index >= self.tracks.len() {
      return false;
    }
    if self.shuffle && self.current != Some(index) {
      if let Some(current) = self.current {
        self.remember(current);
      }
      self.shuffle_forward.clear();
    }
    self.set_current(index);
    true
  }

  pub fn can_next(&self) -> bool {
    self.current.is_some_and(|current| {
      self.repeat == Repeat::Queue
        || if self.shuffle {
          !self.shuffle_forward.is_empty() || !self.remaining.is_empty()
        } else {
          current + 1 < self.tracks.len()
        }
    })
  }

  pub fn can_previous(&self) -> bool {
    self.current.is_some_and(|current| {
      if self.shuffle {
        !self.shuffle_history.is_empty()
      } else {
        current > 0
      }
    })
  }

  pub fn navigate(&mut self, offset: i16, finished: bool) -> Option<usize> {
    let current = self.current?;
    let steps = usize::from(offset.unsigned_abs());
    let index = if finished && self.repeat == Repeat::Track {
      current
    } else if offset > 0 && self.can_next() {
      if self.shuffle {
        self.shuffle_next(current, steps)
      } else if self.repeat == Repeat::Queue {
        (current + steps) % self.tracks.len()
      } else {
        (current + steps).min(self.tracks.len() - 1)
      }
    } else if offset < 0 && self.can_previous() {
      if self.shuffle {
        self.shuffle_previous(current, steps)
      } else {
        current.saturating_sub(steps)
      }
    } else {
      return None;
    };
    self.set_current(index);
    Some(index)
  }

  fn set_current(&mut self, index: usize) {
    self.current = Some(index);
    self.position = 0.0;
    self.remaining.retain(|&entry| entry != index);
  }

  fn remember(&mut self, index: usize) {
    if self.shuffle_history.len() == SHUFFLE_HISTORY_LIMIT {
      self.shuffle_history.pop_front();
    }
    self.shuffle_history.push_back(index);
  }

  fn shuffle_next(&mut self, mut current: usize, mut steps: usize) -> usize {
    while steps > 0 {
      let Some(index) = self.shuffle_forward.pop() else {
        break;
      };
      self.remember(current);
      current = index;
      steps -= 1;
    }
    let last_played = current;
    for _ in 0..steps {
      if self.remaining.is_empty() && self.repeat == Repeat::Queue {
        self.rebuild_remaining(Some(current));
      }
      let Some(index) = self.remaining.pop() else {
        break;
      };
      current = index;
    }
    // Fresh tracks skipped within a burst never played.
    if current != last_played {
      self.remember(last_played);
    }
    current
  }

  fn shuffle_previous(&mut self, mut current: usize, steps: usize) -> usize {
    for _ in 0..steps {
      let Some(index) = self.shuffle_history.pop_back() else {
        break;
      };
      self.shuffle_forward.push(current);
      current = index;
    }
    current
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
      self.reset_shuffle();
    }
  }

  pub fn remove(&mut self, index: usize) -> bool {
    if index >= self.tracks.len() {
      return false;
    }
    self.tracks.remove(index);
    let remap = |entry: &mut usize| {
      if *entry == index {
        return false;
      }
      if *entry > index {
        *entry -= 1;
      }
      true
    };
    self.remaining.retain_mut(remap);
    self.shuffle_history.retain_mut(remap);
    self.shuffle_forward.retain_mut(remap);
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
      .chain(&mut self.shuffle_history)
      .chain(&mut self.shuffle_forward)
      .for_each(|index| *index = move_index(*index));
    true
  }

  pub fn replace(&mut self, tracks: Vec<PathBuf>) {
    self.tracks = tracks;
    self.current = None;
    self.position = 0.0;
    self.reset_shuffle();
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
    self
      .shuffle_history
      .retain(|index| *index < self.tracks.len());
    self
      .shuffle_forward
      .retain(|index| *index < self.tracks.len());
    self.shuffle_history.truncate(SHUFFLE_HISTORY_LIMIT);
    self.shuffle_forward.truncate(SHUFFLE_HISTORY_LIMIT);
  }

  fn reset_shuffle(&mut self) {
    self.shuffle_history.clear();
    self.shuffle_forward.clear();
    self.rebuild_remaining(self.current);
  }

  fn rebuild_remaining(&mut self, current: Option<usize>) {
    self.remaining.clear();
    if self.shuffle {
      self
        .remaining
        .extend((0..self.tracks.len()).filter(|index| Some(*index) != current));
      self.remaining.shuffle(&mut rng());
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn shuffle_queue() -> Queue {
    let mut queue = Queue::default();
    queue.append(["a", "b", "c", "d"].map(PathBuf::from).to_vec());
    assert!(queue.select(2));
    queue.set_shuffle(true);
    queue.remaining = vec![3, 1, 0];
    queue
  }

  #[test]
  fn shuffle_retraces_played_tracks_before_drawing_again() {
    let mut queue = shuffle_queue();
    assert_eq!(queue.navigate(-1, false), None);
    assert_eq!(queue.navigate(1, true), Some(0));
    assert!(queue.can_previous());
    assert_eq!(queue.navigate(-1, false), Some(2));
    assert_eq!(queue.navigate(1, false), Some(0));
    assert_eq!(queue.navigate(2, false), Some(3));
    assert!(!queue.can_next());
    assert_eq!(queue.navigate(-1, false), Some(0));
    assert_eq!(queue.navigate(1, false), Some(3));
    assert_eq!(queue.navigate(-2, false), Some(2));
    assert!(!queue.can_previous());
  }

  #[test]
  fn shuffle_navigation_survives_reordering_and_drops_removed_tracks() {
    let mut queue = shuffle_queue();
    assert_eq!(queue.navigate(1, false), Some(0));
    assert_eq!(queue.navigate(1, false), Some(1));
    assert_eq!(queue.navigate(-1, false), Some(0));
    assert!(queue.move_track(2, 0));
    assert!(queue.remove(2));
    assert_eq!(queue.navigate(-1, false), Some(0));
    assert_eq!(queue.navigate(1, false), Some(1));
    assert_eq!(queue.navigate(1, false), Some(2));
    queue.replace(vec![PathBuf::from("different")]);
    assert!(queue.select(0));
    assert!(!queue.can_previous());
  }
}

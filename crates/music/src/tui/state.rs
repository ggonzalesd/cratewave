use std::{path::PathBuf, time::Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use player_core::{EQ_MAX_GAIN, Effects, Equalizer, Filter, MAX_RATING, Repeat, Space};
use player_protocol::{Command, Playback, Snapshot};
use ratatui::widgets::ListState;

use crate::media::FileInfo;

use super::{
  catalog::{Catalog, Row},
  spectrum::{Spectrum, SpectrumMode},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Input {
  Add,
  Save,
  Search,
}

impl Input {
  pub(super) fn label(self) -> &'static str {
    match self {
      Self::Add => "File or folder",
      Self::Save => "Playlist name",
      Self::Search => "Search queue",
    }
  }
}

pub(super) struct Prompt {
  pub(super) input: Input,
  pub(super) text: String,
}

#[derive(Default)]
pub(super) struct EqEditor {
  pub(super) gains: Equalizer,
  pub(super) band: usize,
}

pub(super) struct EffectsEditor {
  pub(super) effects: Effects,
  pub(super) row: usize,
}

impl EffectsEditor {
  pub(super) const ROWS: usize = 5;

  /// Returns the effects to apply when the user confirms them.
  fn key(&mut self, key: KeyCode) -> Option<Effects> {
    match key {
      KeyCode::Up | KeyCode::Char('k') => self.row = self.row.saturating_sub(1),
      KeyCode::Down | KeyCode::Char('j') => self.row = (self.row + 1).min(Self::ROWS - 1),
      KeyCode::Left | KeyCode::Char('-') => self.adjust(false),
      KeyCode::Right | KeyCode::Char('+' | '=') => self.adjust(true),
      KeyCode::Char('0') => {
        self.effects.reverb = 0;
        self.effects.echo = 0;
      }
      KeyCode::Enter => return Some(self.effects),
      _ => {}
    }
    None
  }

  fn adjust(&mut self, up: bool) {
    let percent = |value: u8, max: u8| {
      if up {
        value.saturating_add(5).min(max)
      } else {
        value.saturating_sub(5)
      }
    };
    let effects = &mut self.effects;
    match self.row {
      0 => effects.reverb = percent(effects.reverb, 100),
      1 => {
        effects.space = match (effects.space, up) {
          (Space::Room, true) | (Space::Cathedral, false) => Space::Hall,
          (Space::Hall | Space::Cathedral, true) => Space::Cathedral,
          (Space::Room | Space::Hall, false) => Space::Room,
        }
      }
      2 => effects.echo = percent(effects.echo, 100),
      3 => {
        let delay = if up {
          effects.delay.saturating_add(25)
        } else {
          effects.delay.saturating_sub(25)
        };
        effects.delay = delay.clamp(*Effects::DELAY.start(), *Effects::DELAY.end());
      }
      _ => effects.feedback = percent(effects.feedback, Effects::MAX_FEEDBACK),
    }
  }
}

pub(super) enum PlaylistDialog {
  Copy {
    path: PathBuf,
    destinations: Vec<String>,
    selection: ListState,
  },
  Delete {
    name: String,
  },
}

impl PlaylistDialog {
  fn key(&mut self, key: KeyCode) -> Option<Command> {
    match self {
      Self::Copy {
        path,
        destinations,
        selection,
      } => {
        let index = selection.selected().unwrap_or_default();
        match key {
          KeyCode::Up | KeyCode::Char('k') => selection.select(Some(index.saturating_sub(1))),
          KeyCode::Down | KeyCode::Char('j') => {
            selection.select(Some((index + 1).min(destinations.len() - 1)));
          }
          KeyCode::Enter => {
            return Some(Command::CopyToPlaylist {
              path: path.clone(),
              name: destinations.get(index)?.clone(),
            });
          }
          _ => {}
        }
        None
      }
      Self::Delete { name } => {
        (key == KeyCode::Enter).then(|| Command::Delete { name: name.clone() })
      }
    }
  }
}

pub(super) struct InfoDialog {
  pub(super) path: PathBuf,
  pub(super) info: Option<Box<FileInfo>>,
  pub(super) scroll: u16,
}

impl InfoDialog {
  pub(super) fn new(path: PathBuf) -> Self {
    Self {
      path,
      info: None,
      scroll: 0,
    }
  }

  pub(super) fn key(&mut self, key: KeyCode) {
    match key {
      KeyCode::Up | KeyCode::Char('k') => self.scroll = self.scroll.saturating_sub(1),
      KeyCode::Down | KeyCode::Char('j') => self.scroll = self.scroll.saturating_add(1),
      _ => {}
    }
  }
}

pub(super) enum Action {
  Command(Command),
  Inspect(PathBuf),
  Volume(f64),
  CycleFilter,
  CycleRepeat,
  ToggleShuffle,
}

impl Action {
  pub(super) fn resolve(
    self,
    status: impl FnOnce() -> anyhow::Result<Snapshot>,
  ) -> anyhow::Result<Command> {
    let command = match self {
      Self::Command(command) => command,
      Self::Inspect(_) => unreachable!("handled by the TUI worker"),
      Self::Volume(delta) => Command::Volume {
        value: (status()?.volume + delta).clamp(0.0, 100.0),
      },
      Self::CycleFilter => Command::Filter {
        preset: match status()?.filter {
          Filter::Off => Filter::Bass,
          Filter::Bass => Filter::Voice,
          Filter::Voice => Filter::Off,
        },
      },
      Self::CycleRepeat => Command::Repeat {
        mode: match status()?.repeat {
          Repeat::Off => Repeat::Track,
          Repeat::Track => Repeat::Queue,
          Repeat::Queue => Repeat::Off,
        },
      },
      Self::ToggleShuffle => Command::Shuffle {
        enabled: !status()?.shuffle,
      },
    };
    Ok(command)
  }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Tab {
  #[default]
  Queue,
  Library,
  Playlists,
}

impl Tab {
  fn next(self) -> Self {
    match self {
      Self::Queue => Self::Library,
      Self::Library => Self::Playlists,
      Self::Playlists => Self::Queue,
    }
  }
}

#[derive(Default)]
pub(super) struct View {
  pub(super) direct: bool,
  pub(super) list: ListState,
  pub(super) tab: Tab,
  pub(super) catalog: Catalog,
  pub(super) prompt: Option<Prompt>,
  pub(super) query: String,
  pub(super) notice: Option<String>,
  pub(super) disconnected: bool,
  pub(super) server_update: bool,
  pub(super) help: bool,
  pub(super) help_scroll: u16,
  pub(super) equalizer: Option<EqEditor>,
  pub(super) effects: Option<EffectsEditor>,
  pub(super) info_dialog: Option<InfoDialog>,
  pub(super) playlist_dialog: Option<PlaylistDialog>,
  pub(super) spectrum: Option<Spectrum>,
  pub(super) spectrum_mode: SpectrumMode,
  received_at: Option<Instant>,
}

impl View {
  pub(super) fn new(direct: bool) -> Self {
    Self {
      direct,
      ..Self::default()
    }
  }

  pub(super) fn modal(&self) -> bool {
    self.help
      || self.equalizer.is_some()
      || self.effects.is_some()
      || self.playlist_dialog.is_some()
      || self.info_dialog.is_some()
  }

  /// Whether Esc has nothing left to close.
  pub(super) fn at_root(&self) -> bool {
    self.spectrum.is_none()
      && match self.tab {
        Tab::Queue => self.query.is_empty(),
        Tab::Library => self.catalog.at_root(),
        Tab::Playlists => true,
      }
  }

  pub(super) fn accept_library(&mut self, state: &Snapshot) {
    self.catalog.rebuild(&state.tracks);
    self.select(self.list.selected().unwrap_or_default(), state);
  }

  pub(super) fn open_playlist(&mut self, state: Option<&Snapshot>) {
    self.tab = Tab::Queue;
    self.query.clear();
    self.list = ListState::default();
    self.notice = None;
    if let Some(state) = state {
      self.select(0, state);
    }
  }

  pub(super) fn accept(&mut self, state: &Snapshot) {
    self.received_at = Some(Instant::now());
    if !self.catalog.matches(&state.tracks) {
      self.catalog.rebuild(&state.tracks);
    }
    self.select(self.list.selected().unwrap_or_default(), state);
  }

  pub(super) fn position(&self, state: &Snapshot) -> f64 {
    let elapsed = self
      .received_at
      .filter(|_| !self.disconnected && state.playback == Playback::Playing)
      .map_or(0.0, |instant| instant.elapsed().as_secs_f64());
    (state.position + elapsed).min(state.duration.unwrap_or(f64::INFINITY))
  }

  pub(super) fn select(&mut self, index: usize, state: &Snapshot) {
    let len = match self.tab {
      Tab::Playlists => state.playlists.len(),
      Tab::Library => self.catalog.rows().len(),
      Tab::Queue if self.search_text().is_empty() => state.tracks.len(),
      Tab::Queue => self.visible(state).len(),
    };
    self
      .list
      .select(len.checked_sub(1).map(|last| index.min(last)));
  }

  pub(super) fn seek(&self, fraction: f64, state: &Snapshot) -> Option<Command> {
    state
      .duration
      .filter(|duration| *duration > 0.0 && state.current.is_some())
      .map(|duration| Command::Seek {
        seconds: duration * fraction.clamp(0.0, 1.0),
      })
  }

  pub(super) fn search_text(&self) -> &str {
    self
      .prompt
      .as_ref()
      .filter(|prompt| prompt.input == Input::Search)
      .map_or(self.query.as_str(), |prompt| prompt.text.as_str())
  }

  pub(super) fn visible(&self, state: &Snapshot) -> Vec<usize> {
    let query = self.search_text().to_lowercase();
    if query.is_empty() {
      return (0..state.tracks.len()).collect();
    }
    self.catalog.search(&query)
  }

  pub(super) fn key(&mut self, key: KeyEvent, state: Option<&Snapshot>) -> Option<Action> {
    if let Some(dialog) = &mut self.info_dialog {
      match key.code {
        KeyCode::Esc | KeyCode::Char('i') => self.info_dialog = None,
        code => dialog.key(code),
      }
      return None;
    }
    if let Some(dialog) = &mut self.playlist_dialog {
      let command = dialog.key(key.code);
      if command.is_some() || key.code == KeyCode::Esc {
        self.playlist_dialog = None;
      }
      return command.map(Action::Command);
    }
    if let Some(editor) = &mut self.effects {
      if matches!(key.code, KeyCode::Esc | KeyCode::Char('x')) {
        self.effects = None;
        return None;
      }
      // The dialog stays open so different settings can be compared.
      return editor
        .key(key.code)
        .map(|effects| Action::Command(Command::Effects { effects }));
    }
    if let Some(editor) = &mut self.equalizer {
      let gain = &mut editor.gains[editor.band];
      match key.code {
        KeyCode::Up | KeyCode::Char('k') => editor.band = editor.band.saturating_sub(1),
        KeyCode::Down | KeyCode::Char('j') => {
          editor.band = (editor.band + 1).min(editor.gains.len() - 1);
        }
        KeyCode::Left | KeyCode::Char('-') => *gain = (*gain - 1).max(-EQ_MAX_GAIN),
        KeyCode::Right | KeyCode::Char('+' | '=') => *gain = (*gain + 1).min(EQ_MAX_GAIN),
        KeyCode::Char('0') => editor.gains.fill(0),
        KeyCode::Esc => self.equalizer = None,
        KeyCode::Enter => {
          let editor = self.equalizer.take()?;
          return Some(Action::Command(Command::Equalizer {
            gains: editor.gains,
          }));
        }
        _ => {}
      }
      return None;
    }
    if self.help {
      match key.code {
        KeyCode::Esc | KeyCode::Char('?') => self.help = false,
        KeyCode::Up | KeyCode::Char('k') => self.help_scroll = self.help_scroll.saturating_sub(1),
        KeyCode::Down | KeyCode::Char('j') => self.help_scroll = self.help_scroll.saturating_add(1),
        _ => {}
      }
      return None;
    }
    if let Some(prompt) = &mut self.prompt {
      let searching = prompt.input == Input::Search;
      match key.code {
        KeyCode::Esc => self.prompt = None,
        KeyCode::Backspace => {
          prompt.text.pop();
        }
        KeyCode::Char(character)
          if !key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
            && !character.is_control() =>
        {
          prompt.text.push(character)
        }
        KeyCode::Enter => {
          let Prompt { input, text } = self.prompt.take()?;
          return match input {
            Input::Add if !text.is_empty() => Some(Command::Enqueue {
              paths: vec![PathBuf::from(text)],
              play: false,
            }),
            Input::Save if !text.trim().is_empty() => Some(Command::Save { name: text }),
            Input::Search => {
              self.query = text;
              None
            }
            _ => None,
          }
          .map(Action::Command);
        }
        _ => {}
      }
      if searching {
        self.list = ListState::default();
        if let Some(state) = state {
          self.select(0, state);
        }
      }
      return None;
    }

    if key.code == KeyCode::Char('v') || (key.code == KeyCode::Esc && self.spectrum.is_some()) {
      self.spectrum = self.spectrum.is_none().then(Spectrum::new);
      return None;
    }
    if key.code == KeyCode::Char('m') && self.spectrum.is_some() {
      self.spectrum_mode = self.spectrum_mode.other();
      return None;
    }
    if !self.direct
      && key.code == KeyCode::Char('s')
      && self.spectrum.is_none()
      && let Some(name) = state.and_then(|state| state.active_playlist.clone())
    {
      return Some(Action::Command(Command::Save { name }));
    }
    let input = match key.code {
      KeyCode::Char('a')
        if !self.direct && self.tab != Tab::Playlists && self.spectrum.is_none() =>
      {
        Some(Input::Add)
      }
      KeyCode::Char('s' | 'S') if !self.direct && self.spectrum.is_none() => Some(Input::Save),
      KeyCode::Char('/')
        if !self.direct && self.tab != Tab::Playlists && self.spectrum.is_none() =>
      {
        // Search covers every artist and album, so it always shows the queue.
        self.tab = Tab::Queue;
        Some(Input::Search)
      }
      KeyCode::Char('?') => {
        self.help = true;
        self.help_scroll = 0;
        None
      }
      _ => None,
    };
    if let Some(input) = input {
      let text = if input == Input::Search {
        self.query.clone()
      } else {
        String::new()
      };
      self.prompt = Some(Prompt { input, text });
      return None;
    }
    let state = state?;
    if key.code == KeyCode::Char('e') {
      self.equalizer = Some(EqEditor {
        gains: state.equalizer.unwrap_or_default(),
        band: 0,
      });
      return None;
    }
    if key.code == KeyCode::Char('x') {
      self.effects = Some(EffectsEditor {
        effects: state.effects,
        row: 0,
      });
      return None;
    }
    let action = match key.code {
      KeyCode::Char('+' | '=') => Some(Action::Volume(5.0)),
      KeyCode::Char('-') => Some(Action::Volume(-5.0)),
      KeyCode::Char('f') => Some(Action::CycleFilter),
      KeyCode::Char('r') if self.direct => Some(Action::Command(Command::Repeat {
        mode: if state.repeat == Repeat::Off {
          Repeat::Track
        } else {
          Repeat::Off
        },
      })),
      KeyCode::Char('r') => Some(Action::CycleRepeat),
      KeyCode::Char('z') if !self.direct => Some(Action::ToggleShuffle),
      KeyCode::Home => self.seek(0.0, state).map(Action::Command),
      KeyCode::End => self.seek(1.0, state).map(Action::Command),
      KeyCode::Char(' ') => Some(Action::Command(Command::Toggle)),
      KeyCode::Char('n') if !self.direct => Some(Action::Command(Command::Next)),
      KeyCode::Char('p') if !self.direct => Some(Action::Command(Command::Previous)),
      KeyCode::Left => Some(Action::Command(Command::SeekRelative { seconds: -5.0 })),
      KeyCode::Right => Some(Action::Command(Command::SeekRelative { seconds: 5.0 })),
      _ => None,
    };
    if action.is_some() || self.spectrum.is_some() {
      return action;
    }
    if self.direct {
      if key.code == KeyCode::Char('i') {
        return self.inspect(state.tracks.get(state.current?)?.clone());
      }
      return None;
    }
    let cursor = self.list.selected().unwrap_or_default();
    let playlists = self.tab == Tab::Playlists;
    let (index, len) = match self.tab {
      Tab::Queue => {
        let visible = self.visible(state);
        (visible.get(cursor).copied(), visible.len())
      }
      Tab::Library => (
        match self.catalog.rows().get(cursor) {
          Some(Row::Track(index)) => Some(*index),
          _ => None,
        },
        self.catalog.rows().len(),
      ),
      Tab::Playlists => (None, state.playlists.len()),
    };
    let playlist = state.playlists.keys().nth(cursor).cloned();
    if key.code == KeyCode::Char('i') && !playlists {
      let path = state.tracks.get(index?)?.clone();
      return self.inspect(path);
    }
    match key.code {
      KeyCode::Esc | KeyCode::Backspace if self.tab == Tab::Library => {
        if let Some(row) = self.catalog.leave() {
          self.list = ListState::default();
          self.select(row, state);
        }
        None
      }
      KeyCode::Enter if self.tab == Tab::Library && index.is_none() => {
        if self.catalog.enter(cursor) {
          self.list = ListState::default();
          self.select(0, state);
        }
        None
      }
      KeyCode::Esc if !self.query.is_empty() && self.tab == Tab::Queue => {
        self.query.clear();
        self.select(0, state);
        None
      }
      KeyCode::Tab => {
        self.tab = self.tab.next();
        self.list = ListState::default();
        self.select(0, state);
        None
      }
      KeyCode::Up | KeyCode::Char('k') => {
        self.select(cursor.saturating_sub(1), state);
        None
      }
      KeyCode::Down | KeyCode::Char('j') => {
        self.select(cursor.saturating_add(1), state);
        None
      }
      KeyCode::Enter if playlists => playlist.map(|name| Command::Load { name }),
      KeyCode::Enter => index.map(|index| Command::Select { index }),
      KeyCode::Char('d') if playlists => {
        self.playlist_dialog = playlist.map(|name| PlaylistDialog::Delete { name });
        None
      }
      KeyCode::Char('d') if self.tab == Tab::Queue => index.map(|index| Command::Remove { index }),
      KeyCode::Char('c') if !playlists => {
        if let Some(index) = index {
          let destinations: Vec<_> = state
            .playlists
            .keys()
            .filter(|name| Some(*name) != state.active_playlist.as_ref())
            .cloned()
            .collect();
          if destinations.is_empty() {
            self.notice = Some("Create another playlist with S first".to_owned());
          } else {
            self.playlist_dialog = Some(PlaylistDialog::Copy {
              path: state.tracks[index].clone(),
              destinations,
              selection: ListState::default().with_selected(Some(0)),
            });
          }
        }
        None
      }
      KeyCode::Char(digit) if !playlists && digit.is_ascii_digit() => {
        let rating = digit as u8 - b'0';
        index
          .filter(|_| rating <= MAX_RATING)
          .map(|index| Command::SetRating {
            path: state.tracks[index].clone(),
            rating: (rating > 0).then_some(rating),
          })
      }
      KeyCode::Char('K' | 'J') if self.tab == Tab::Queue && self.query.is_empty() => {
        let target = if key.code == KeyCode::Char('K') {
          cursor.checked_sub(1)
        } else {
          Some(cursor + 1).filter(|&to| to < len)
        };
        index.zip(target).map(|(from, to)| {
          self.select(to, state);
          Command::Move { from, to }
        })
      }
      _ => None,
    }
    .map(Action::Command)
  }

  fn inspect(&mut self, path: PathBuf) -> Option<Action> {
    self.info_dialog = Some(InfoDialog::new(path.clone()));
    Some(Action::Inspect(path))
  }
}

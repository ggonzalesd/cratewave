use std::{
  env,
  fmt::Write as _,
  io::{self, IsTerminal, Write},
  os::fd::AsFd,
  path::{Path, PathBuf},
};

use anyhow::{Result, ensure};
use console::{Key, Term, truncate_str};
use image::{ImageReader, RgbImage, imageops::FilterType};
use nix::{
  poll::{PollFd, PollFlags, poll},
  sys::termios::{self, SetArg, Termios},
};
use player_core::{Filter, Repeat};
use player_protocol::{Command, Playback, Snapshot};

use crate::{ipc, player::title};

const COVER_WIDTH: u32 = 10;
const COVER_HEIGHT: u32 = 8;

struct Screen(Termios);

impl Screen {
  fn enter() -> Result<Self> {
    let stdin = io::stdin();
    let original = termios::tcgetattr(&stdin)?;
    let mut raw = original.clone();
    termios::cfmakeraw(&mut raw);
    raw.output_flags = original.output_flags;
    termios::tcsetattr(&stdin, SetArg::TCSANOW, &raw)?;
    let screen = Self(original);
    write!(io::stdout(), "\x1b[?1049h\x1b[?25l")?;
    io::stdout().flush()?;
    Ok(screen)
  }
}

impl Drop for Screen {
  fn drop(&mut self) {
    let _ = termios::tcsetattr(io::stdin(), SetArg::TCSANOW, &self.0);
    let _ = write!(io::stdout(), "\x1b[0m\x1b[?25h\x1b[?1049l");
    let _ = io::stdout().flush();
  }
}

#[derive(Clone, Copy)]
enum Input {
  Add,
  Save,
  Search,
}

impl Input {
  fn label(self) -> &'static str {
    match self {
      Self::Add => "Path",
      Self::Save => "Playlist name",
      Self::Search => "Search queue",
    }
  }
}

#[derive(Default)]
struct View {
  cursor: usize,
  playlists: bool,
  prompt: Option<(Input, String)>,
  query: String,
  notice: Option<String>,
  art_path: Option<PathBuf>,
  art: Option<RgbImage>,
}

pub fn require_terminal() -> Result<()> {
  ensure!(
    io::stdin().is_terminal() && io::stdout().is_terminal(),
    "the TUI needs a terminal; use 'music --help' for command-line controls"
  );
  Ok(())
}

pub fn run(socket: &Path) -> Result<()> {
  let _screen = Screen::enter()?;
  let terminal = Term::stdout();
  let stdin = io::stdin();
  let mut input = [PollFd::new(stdin.as_fd(), PollFlags::POLLIN)];
  let mut view = View::default();
  loop {
    let state = ipc::status(socket)?;
    let (height, width) = terminal.size();
    view.draw(&state, usize::from(width), usize::from(height))?;
    if poll(&mut input, 250_u16)? > 0 {
      let flags = input[0].revents().unwrap_or_else(PollFlags::empty);
      if flags.intersects(PollFlags::POLLHUP | PollFlags::POLLERR | PollFlags::POLLNVAL)
        || (flags.contains(PollFlags::POLLIN)
          && !view.key(terminal.read_key_raw()?, &state, socket))
      {
        return Ok(());
      }
    }
  }
}

impl View {
  fn visible(&self, state: &Snapshot) -> Vec<usize> {
    state
      .tracks
      .iter()
      .enumerate()
      .filter_map(|(index, path)| {
        let path_matches = path.to_string_lossy().to_lowercase().contains(&self.query);
        let media_matches = state.current == Some(index)
          && [&state.media.title, &state.media.artist, &state.media.album]
            .into_iter()
            .flatten()
            .any(|tag| tag.to_lowercase().contains(&self.query));
        (path_matches || media_matches).then_some(index)
      })
      .collect()
  }

  fn key(&mut self, key: Key, state: &Snapshot, socket: &Path) -> bool {
    if key == Key::CtrlC {
      return false;
    }
    if let Some((_, text)) = &mut self.prompt {
      match key {
        Key::Escape => self.prompt = None,
        Key::Backspace => {
          text.pop();
        }
        Key::Char(character) if !character.is_control() => text.push(character),
        Key::Enter => {
          let (input, text) = self.prompt.take().expect("active prompt");
          match input {
            Input::Add => self.send(
              socket,
              Command::Enqueue {
                paths: vec![PathBuf::from(text)],
                play: false,
              },
            ),
            Input::Save => self.send(socket, Command::Save { name: text }),
            Input::Search => {
              self.query = text.to_lowercase();
              self.cursor = 0;
            }
          }
        }
        _ => {}
      }
      return true;
    }

    let visible = self.visible(state);
    let index = visible.get(self.cursor).copied();
    let playlist = state.playlists.keys().nth(self.cursor).cloned();
    let len = if self.playlists {
      state.playlists.len()
    } else {
      visible.len()
    };
    self.notice = None;
    let command = match key {
      Key::Char('q') | Key::Escape => return false,
      Key::Tab => {
        self.playlists = !self.playlists;
        self.cursor = 0;
        None
      }
      Key::ArrowUp | Key::Char('k') => {
        self.cursor = self.cursor.saturating_sub(1);
        None
      }
      Key::ArrowDown | Key::Char('j') => {
        self.cursor = (self.cursor + 1).min(len.saturating_sub(1));
        None
      }
      Key::Char('a') => self.prompt(Input::Add),
      Key::Char('s') => self.prompt(Input::Save),
      Key::Char('/') if !self.playlists => self.prompt(Input::Search),
      Key::Enter if self.playlists => playlist.map(|name| Command::Load { name }),
      Key::Enter => index.map(|index| Command::Select { index }),
      Key::Char('d') if self.playlists => playlist.map(|name| Command::Delete { name }),
      Key::Char('d') => index.map(|index| Command::Remove { index }),
      Key::Char('K' | 'J') if !self.playlists && self.query.is_empty() => {
        let target = if key == Key::Char('K') {
          self.cursor.checked_sub(1)
        } else {
          Some(self.cursor + 1).filter(|&to| to < len)
        };
        index.zip(target).map(|(from, to)| {
          self.cursor = to;
          Command::Move { from, to }
        })
      }
      Key::Char(' ') => Some(Command::Toggle),
      Key::Char('n') => Some(Command::Next),
      Key::Char('p') => Some(Command::Previous),
      Key::ArrowLeft => Some(Command::SeekRelative { seconds: -5.0 }),
      Key::ArrowRight => Some(Command::SeekRelative { seconds: 5.0 }),
      Key::Char('+' | '=') => Some(Command::Volume {
        value: (state.volume + 5.0).min(100.0),
      }),
      Key::Char('-') => Some(Command::Volume {
        value: (state.volume - 5.0).max(0.0),
      }),
      Key::Char('f') => Some(Command::Filter {
        preset: match state.filter {
          Filter::Off => Filter::Bass,
          Filter::Bass => Filter::Voice,
          Filter::Voice => Filter::Off,
        },
      }),
      Key::Char('r') => Some(Command::Repeat {
        mode: match state.repeat {
          Repeat::Off => Repeat::Track,
          Repeat::Track => Repeat::Queue,
          Repeat::Queue => Repeat::Off,
        },
      }),
      Key::Char('z') => Some(Command::Shuffle {
        enabled: !state.shuffle,
      }),
      _ => None,
    };
    if let Some(command) = command {
      self.send(socket, command);
    }
    true
  }

  fn prompt(&mut self, input: Input) -> Option<Command> {
    self.prompt = Some((input, String::new()));
    None
  }

  fn send(&mut self, socket: &Path, command: Command) {
    self.notice = ipc::send(socket, command)
      .err()
      .map(|error| error.to_string());
  }

  fn draw(&mut self, state: &Snapshot, width: usize, height: usize) -> Result<()> {
    let mut output = String::from("\x1b[H");
    let mut line = 0;
    let mut row = |text: &str| {
      if line < height {
        output.push_str(&truncate_str(text, width, "…"));
        output.push_str("\x1b[K");
        line += 1;
        if line < height {
          output.push_str("\r\n");
        }
      }
    };

    let visible = self.visible(state);
    let entries = if self.playlists {
      state.playlists.len()
    } else {
      visible.len()
    };
    self.cursor = self.cursor.min(entries.saturating_sub(1));
    if self.art_path != state.media.cover {
      self.art_path.clone_from(&state.media.cover);
      self.art = self.art_path.as_deref().and_then(load_art);
    }
    let selected = state.current.and_then(|index| state.tracks.get(index));
    let name = selected
      .map(|path| title(&state.media, path))
      .unwrap_or_else(|| "No track selected".to_owned());
    let position = format!(
      "{} / {}",
      minutes(state.position),
      state.duration.map(minutes).as_deref().unwrap_or("--:--")
    );
    let playback = match state.playback {
      Playback::Playing => "Playing",
      Playback::Paused => "Paused",
      Playback::Stopped => "Stopped",
    };
    let details = [
      clean(&name),
      clean(
        &[&state.media.artist, &state.media.album]
          .into_iter()
          .flatten()
          .map(String::as_str)
          .collect::<Vec<_>>()
          .join("  ·  "),
      ),
      format!("{playback}   {position}   Volume {:.0}%", state.volume),
      format!(
        "EQ {:?}   Repeat {:?}{}",
        state.filter,
        state.repeat,
        if state.shuffle { "   Shuffle" } else { "" }
      ),
    ];
    for (index, detail) in details.iter().enumerate() {
      let art = if width > 35 && height > 10 {
        self
          .art
          .as_ref()
          .map(|image| art_row(image, index))
          .unwrap_or_default()
      } else {
        String::new()
      };
      let separator = if art.is_empty() { "" } else { "  " };
      row(&format!("{art}{separator}{detail}"));
    }
    row(&waveform(state, width));
    if self.playlists {
      row("Playlists");
    } else if self.query.is_empty() {
      row("Queue");
    } else {
      row(&format!("Queue  /{}", clean(&self.query)));
    }
    let window = height.saturating_sub(9);
    let start = self.cursor.saturating_sub(window.saturating_sub(1));
    for offset in 0..window {
      let index = start + offset;
      let prefix = if index == self.cursor { "›" } else { " " };
      if self.playlists {
        if let Some((name, count)) = state.playlists.iter().nth(index) {
          row(&format!("{prefix}  {}  ({count})", clean(name)));
        } else {
          row("");
        }
      } else if let Some(&entry) = visible.get(index) {
        let path = &state.tracks[entry];
        let marker = if state.current == Some(entry) {
          "●"
        } else {
          " "
        };
        let label = path
          .file_name()
          .unwrap_or(path.as_os_str())
          .to_string_lossy();
        row(&format!(
          "{prefix}{marker} {:>3}  {}",
          entry + 1,
          clean(&label)
        ));
      } else {
        row("");
      }
    }
    row("Space pause  ←/→ seek  n/p track  +/- volume  f EQ  r repeat  z shuffle");
    row("↑/↓ select  Enter open  a add  d delete  J/K move  / search  Tab lists  s save  q detach");
    if let Some((input, text)) = &self.prompt {
      row(&format!("{}  {}▏", input.label(), clean(text)));
    } else {
      row(&clean(
        self
          .notice
          .as_deref()
          .or(state.error.as_deref())
          .unwrap_or_default(),
      ));
    }
    output.push_str("\x1b[J");
    let mut stdout = io::stdout().lock();
    stdout.write_all(output.as_bytes())?;
    stdout.flush()?;
    Ok(())
  }
}

fn load_art(path: &Path) -> Option<RgbImage> {
  let mut reader = ImageReader::open(path).ok()?.with_guessed_format().ok()?;
  let mut limits = image::Limits::default();
  limits.max_image_width = Some(8192);
  limits.max_image_height = Some(8192);
  limits.max_alloc = Some(32 * 1024 * 1024);
  reader.limits(limits);
  Some(
    reader
      .decode()
      .ok()?
      .resize_exact(COVER_WIDTH, COVER_HEIGHT, FilterType::Triangle)
      .into_rgb8(),
  )
}

fn art_row(image: &RgbImage, row: usize) -> String {
  let mut glyphs = String::new();
  for column in 0..COVER_WIDTH {
    let y = row as u32 * 2;
    let [r, g, b] = image.get_pixel(column, y).0;
    let [br, bg, bb] = image.get_pixel(column, y + 1).0;
    if env::var_os("NO_COLOR").is_some() {
      glyphs.push(if u16::from(r) + u16::from(g) + u16::from(b) > 300 {
        '■'
      } else {
        '·'
      });
    } else {
      let _ = write!(
        glyphs,
        "\x1b[38;2;{r};{g};{b}m\x1b[48;2;{br};{bg};{bb}m▀\x1b[0m"
      );
    }
  }
  glyphs
}

fn waveform(state: &Snapshot, width: usize) -> String {
  let width = width.min(100);
  let progress = state
    .duration
    .map_or(0.0, |duration| (state.position / duration).clamp(0.0, 1.0));
  let cursor = (progress * width.saturating_sub(1) as f64).round() as usize;
  let peaks = &state.media.waveform;
  let bars = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
  (0..width)
    .map(|column| {
      if state.duration.is_some() && column == cursor {
        return '│';
      }
      if peaks.is_empty() {
        return '─';
      }
      let start = column * peaks.len() / width;
      let end = (((column + 1) * peaks.len()) / width).max(start + 1);
      let amplitude = peaks[start..end]
        .iter()
        .map(|[low, high]| low.unsigned_abs().max(high.unsigned_abs()))
        .max()
        .unwrap_or(0);
      bars[(usize::from(amplitude) * 7) / 32768]
    })
    .collect()
}

fn clean(text: &str) -> String {
  text
    .chars()
    .map(|character| {
      if character.is_control() {
        ' '
      } else {
        character
      }
    })
    .collect()
}

fn minutes(seconds: f64) -> String {
  let seconds = seconds.max(0.0) as u64;
  format!("{}:{:02}", seconds / 60, seconds % 60)
}

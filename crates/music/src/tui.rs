#![forbid(unsafe_code)]

mod art;
mod catalog;
mod dialogs;
mod direct;
mod display;
mod spectrum;
mod state;
mod waveform;

use std::{
  env,
  io::{self, IsTerminal, Stdout},
  path::{Path, PathBuf},
  sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TrySendError},
  thread,
  time::{Duration, Instant},
};

use anyhow::{Result, bail, ensure};
use crossterm::{
  event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEventKind, KeyModifiers,
    MouseButton, MouseEventKind,
  },
  execute,
  terminal::{self, Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen},
};
use player_protocol::{Command, Playback, Response, Snapshot, Track};
use ratatui::{Terminal, backend::CrosstermBackend};

use self::{
  art::{Art, Artwork},
  display::Areas,
  state::{Action, View},
};
use crate::{
  ipc,
  media::{self, FileInfo},
  paths::{executable_id, media_files},
  server::build_matches,
};

const FRAME_INTERVAL: Duration = Duration::from_millis(80);
const STATUS_INTERVAL: Duration = Duration::from_millis(250);
const SKIP_DEBOUNCE: Duration = Duration::from_millis(250);
const COMMAND_CAPACITY: usize = 16;

struct Screen(Terminal<CrosstermBackend<Stdout>>);

impl Screen {
  fn enter() -> Result<Self> {
    let mut screen = Self(Terminal::new(CrosstermBackend::new(io::stdout()))?);
    terminal::enable_raw_mode()?;
    execute!(
      screen.0.backend_mut(),
      EnterAlternateScreen,
      Clear(ClearType::All),
      EnableMouseCapture
    )?;
    screen.0.hide_cursor()?;
    Ok(screen)
  }
}

impl Drop for Screen {
  fn drop(&mut self) {
    let _ = execute!(
      self.0.backend_mut(),
      DisableMouseCapture,
      LeaveAlternateScreen
    );
    let _ = self.0.show_cursor();
    let _ = terminal::disable_raw_mode();
  }
}

pub use direct::play_file;

fn has_terminal() -> bool {
  io::stdin().is_terminal() && io::stdout().is_terminal()
}

pub fn require_terminal() -> Result<()> {
  ensure!(
    has_terminal(),
    "the TUI needs a terminal; use 'cratewave --help' for command-line controls"
  );
  Ok(())
}

enum Update {
  Terminal(io::Result<Event>),
  State(Box<Snapshot>),
  Disconnected(String),
  CommandNotice(String),
  PlaylistOpened,
  Library(Vec<Track>),
  Cover(art::Request, Option<Art>),
  FileInfo(PathBuf, Box<FileInfo>),
  Finished(Result<()>),
}

pub fn run(socket: &Path) -> Result<()> {
  run_ui(false, |input, output| {
    let command_socket = socket.to_owned();
    let command_output = output.clone();
    thread::Builder::new()
      .name("music-tui-commands".to_owned())
      .spawn(move || send_commands(&command_socket, input, &command_output))?;
    let watch_socket = socket.to_owned();
    thread::Builder::new()
      .name("music-tui-state".to_owned())
      .spawn(move || watch(&watch_socket, &output))?;
    Ok(())
  })
}

fn run_ui(
  direct: bool,
  connect: impl FnOnce(Receiver<Action>, SyncSender<Update>) -> Result<()>,
) -> Result<()> {
  // The terminal answers this query on stdin, so it must run before the input thread.
  let graphics = art::detect();
  let mut screen = Screen::enter()?;
  let (commands, input) = mpsc::sync_channel(COMMAND_CAPACITY);
  let (output, updates) = mpsc::sync_channel(COMMAND_CAPACITY);
  let terminal_output = output.clone();
  thread::Builder::new()
    .name("music-tui-input".to_owned())
    .spawn(move || read_terminal(&terminal_output))?;
  let mut artwork = Artwork::start(graphics, output.clone())?;
  connect(input, output)?;
  let mut view = View::new(direct);
  let executable = executable_id();
  let mut state: Option<Box<Snapshot>> = None;
  let mut areas = Areas::default();
  let mut next_frame = Instant::now();
  let mut pending_skip: Option<(Instant, i16)> = None;
  let mut dirty = true;
  loop {
    let now = Instant::now();
    if let Some((_, offset)) = pending_skip.take_if(|(deadline, _)| now >= *deadline) {
      view.notice = command_notice(&commands, Action::Command(Command::Skip { offset }));
      dirty = true;
    }
    let playing = !view.disconnected
      && state
        .as_deref()
        .is_some_and(|state| state.playback == Playback::Playing);
    let visualizing = view.spectrum.is_some() && !view.modal();
    let interval = if visualizing {
      Some(spectrum::FRAME_INTERVAL)
    } else {
      playing.then_some(FRAME_INTERVAL)
    };
    if dirty || (interval.is_some() && Instant::now() >= next_frame) {
      if let Some(spectrum) = &mut view.spectrum {
        spectrum.update(state.as_deref().filter(|_| !view.disconnected));
      }
      artwork.select(
        state
          .as_deref()
          .and_then(|state| state.media.cover.as_deref()),
      );
      screen.0.draw(|frame| {
        areas = display::draw(frame, &mut view, state.as_deref(), &mut artwork);
      })?;
      next_frame = Instant::now() + interval.unwrap_or_default();
      dirty = false;
    }

    let deadline = [
      interval.map(|_| next_frame),
      pending_skip.map(|(deadline, _)| deadline),
    ]
    .into_iter()
    .flatten()
    .min();
    let update = if let Some(deadline) = deadline {
      updates.recv_timeout(deadline.saturating_duration_since(Instant::now()))
    } else {
      updates.recv().map_err(|_| RecvTimeoutError::Disconnected)
    };
    let terminal_event = match update {
      Err(RecvTimeoutError::Timeout) => continue,
      Err(RecvTimeoutError::Disconnected) => bail!("player and terminal event readers closed"),
      Ok(Update::Terminal(event)) => event?,
      Ok(Update::Finished(result)) => return result,
      Ok(Update::State(snapshot)) => {
        if view.disconnected {
          view.notice = None;
          view.disconnected = false;
        }
        view.server_update = !direct && !build_matches(&snapshot, executable);
        view.accept(&snapshot);
        state = Some(snapshot);
        dirty = true;
        continue;
      }
      Ok(Update::Disconnected(message)) => {
        pending_skip = None;
        view.disconnected = true;
        view.notice = Some(message);
        dirty = true;
        continue;
      }
      Ok(Update::CommandNotice(message)) => {
        view.notice = Some(message);
        dirty = true;
        continue;
      }
      Ok(Update::PlaylistOpened) => {
        view.open_playlist(state.as_deref());
        dirty = true;
        continue;
      }
      Ok(Update::FileInfo(path, info)) => {
        if let Some(dialog) = &mut view.info_dialog
          && dialog.path == path
        {
          dialog.info = Some(info);
          dirty = true;
        }
        continue;
      }
      Ok(Update::Library(tracks)) => {
        view.catalog.replace_tags(tracks);
        if let Some(state) = state.as_deref() {
          view.accept_library(state);
        }
        dirty = true;
        continue;
      }
      Ok(Update::Cover(request, image)) => {
        dirty |= artwork.accept(request, image);
        continue;
      }
    };
    let command = match terminal_event {
      Event::Key(key) if key.kind != KeyEventKind::Release => {
        let quit = (key.code == KeyCode::Char('c')
          && key.modifiers.contains(KeyModifiers::CONTROL))
          || (direct && key.code == KeyCode::Char('q'))
          || (view.prompt.is_none()
            && !view.modal()
            && (key.code == KeyCode::Char('q') || (key.code == KeyCode::Esc && view.at_root())));
        if quit {
          return Ok(());
        }
        view.key(key, state.as_deref())
      }
      Event::Mouse(mouse) if view.prompt.is_none() && !view.modal() => {
        let Some(state) = state.as_deref() else {
          continue;
        };
        match mouse.kind {
          MouseEventKind::Down(MouseButton::Left)
            if areas.wave.contains((mouse.column, mouse.row).into()) =>
          {
            let fraction = f64::from(mouse.column - areas.wave.x)
              / f64::from(areas.wave.width.saturating_sub(1).max(1));
            view.seek(fraction, state).map(Action::Command)
          }
          MouseEventKind::Down(MouseButton::Left)
            if areas.list.contains((mouse.column, mouse.row).into()) =>
          {
            view.select(
              view.list.offset() + usize::from(mouse.row - areas.list.y),
              state,
            );
            None
          }
          MouseEventKind::ScrollUp if areas.list.contains((mouse.column, mouse.row).into()) => {
            view.select(
              view.list.selected().unwrap_or_default().saturating_sub(1),
              state,
            );
            None
          }
          MouseEventKind::ScrollDown if areas.list.contains((mouse.column, mouse.row).into()) => {
            view.select(
              view.list.selected().unwrap_or_default().saturating_add(1),
              state,
            );
            None
          }
          _ => continue,
        }
      }
      Event::Resize(..) => {
        if let Some(spectrum) = &mut view.spectrum {
          spectrum.resize();
        }
        artwork.resize();
        None
      }
      _ => continue,
    };
    dirty = true;
    match command {
      Some(Action::Command(command @ (Command::Next | Command::Previous))) => {
        let step = if matches!(command, Command::Next) {
          1
        } else {
          -1
        };
        let offset = pending_skip
          .map_or(0, |(_, offset)| offset)
          .saturating_add(step);
        pending_skip = (offset != 0).then(|| (Instant::now() + SKIP_DEBOUNCE, offset));
      }
      Some(action) => {
        if matches!(
          action,
          Action::ToggleShuffle
            | Action::Command(
              Command::Toggle
                | Command::Seek { .. }
                | Command::SeekRelative { .. }
                | Command::Load { .. }
                | Command::Select { .. }
            )
        ) {
          pending_skip = None;
        }
        let inspecting = matches!(action, Action::Inspect(_));
        view.notice = command_notice(&commands, action);
        if inspecting && view.notice.is_some() {
          view.info_dialog = None;
        }
      }
      None => {}
    }
  }
}

fn command_notice(commands: &SyncSender<Action>, action: Action) -> Option<String> {
  match commands.try_send(action) {
    Ok(()) => None,
    Err(TrySendError::Full(_)) => Some("Waiting for the player to catch up".to_owned()),
    Err(TrySendError::Disconnected(_)) => Some("Player connection closed".to_owned()),
  }
}

fn read_terminal(output: &SyncSender<Update>) {
  loop {
    let event = event::read();
    let closed = event.is_err();
    if output.send(Update::Terminal(event)).is_err() || closed {
      return;
    }
  }
}

fn send_commands(socket: &Path, commands: Receiver<Action>, output: &SyncSender<Update>) {
  for action in commands {
    if !dispatch(action, output, |action| {
      let command = action.resolve(|| ipc::status(socket))?;
      run_command(command, |command| match command {
        Command::Skip { offset } => {
          send_skip(socket, offset)?;
          Ok(Response::OK)
        }
        command => ipc::send(socket, command),
      })
    }) {
      break;
    }
  }
}

fn dispatch(
  action: Action,
  output: &SyncSender<Update>,
  run: impl FnOnce(Action) -> Result<Option<Update>>,
) -> bool {
  let update = match action {
    Action::Inspect(path) => {
      let info = media::inspect(&path);
      Some(Update::FileInfo(path, Box::new(info)))
    }
    action => run(action).unwrap_or_else(|error| Some(Update::CommandNotice(error.to_string()))),
  };
  update.is_none_or(|update| output.send(update).is_ok())
}

fn run_command(
  command: Command,
  send: impl FnOnce(Command) -> Result<Response>,
) -> Result<Option<Update>> {
  let (command, notice) = match command {
    command @ Command::Load { .. } => {
      send(command)?;
      return Ok(Some(Update::PlaylistOpened));
    }
    Command::Enqueue { paths, play } => {
      let paths = media_files(paths, &env::current_dir()?)?;
      let response = send(Command::Enqueue { paths, play })?;
      let notice = match response {
        Response::Ok {
          enqueue: Some(stats),
        } if stats.duplicates == 0 => {
          format!("Tracks added: {}", stats.added)
        }
        Response::Ok {
          enqueue: Some(stats),
        } => {
          format!(
            "Tracks added: {} · Already present: {}",
            stats.added, stats.duplicates
          )
        }
        _ => "Tracks submitted".to_owned(),
      };
      return Ok(Some(Update::CommandNotice(notice)));
    }
    Command::Save { name } => {
      let notice = format!("Playlist saved · {name}");
      (Command::Save { name }, Some(notice))
    }
    Command::CopyToPlaylist { path, name } => {
      let notice = format!("Track added to {name}");
      (Command::CopyToPlaylist { path, name }, Some(notice))
    }
    Command::Delete { name } => {
      let notice = format!("Playlist removed · {name}");
      (Command::Delete { name }, Some(notice))
    }
    command @ Command::Equalizer { .. } => (command, Some("Equalizer applied".to_owned())),
    command => (command, None),
  };
  send(command)?;
  Ok(notice.map(Update::CommandNotice))
}

fn send_skip(socket: &Path, offset: i16) -> Result<()> {
  if offset.unsigned_abs() > 1 && ipc::status(socket)?.track_navigation.is_some() {
    return ipc::send(socket, Command::Skip { offset }).map(|_| ());
  }
  // Older servers can still handle individual skips.
  for _ in 0..offset.unsigned_abs() {
    let command = if offset > 0 {
      Command::Next
    } else {
      Command::Previous
    };
    ipc::send(socket, command)?;
  }
  Ok(())
}

fn watch(socket: &Path, output: &SyncSender<Update>) {
  let mut library = None;
  let mut previous = None;
  loop {
    if let Ok(mut stream) = ipc::subscribe(socket) {
      while let Ok(Response::State { state }) = ipc::read_line::<Response>(&mut stream) {
        previous = None;
        if !receive_state(socket, state, &mut library, output) {
          return;
        }
      }
    }

    // A previously launched server may still be running protocol v1 without Subscribe.
    let retry_at = Instant::now() + Duration::from_secs(2);
    loop {
      let wait = match ipc::status(socket) {
        Ok(snapshot) => {
          if previous.as_ref() != Some(&snapshot) {
            previous = Some(snapshot.clone());
            if !receive_state(socket, Box::new(snapshot), &mut library, output) {
              return;
            }
          }
          STATUS_INTERVAL
        }
        Err(error) => {
          previous = None;
          if output
            .send(Update::Disconnected(error.to_string()))
            .is_err()
          {
            return;
          }
          Duration::from_secs(1)
        }
      };
      thread::sleep(wait);
      if Instant::now() >= retry_at {
        break;
      }
    }
  }
}

/// Forwards a snapshot, preceded by the library when the server has a newer one.
fn receive_state(
  socket: &Path,
  snapshot: Box<Snapshot>,
  library: &mut Option<(Option<u32>, u64)>,
  output: &SyncSender<Update>,
) -> bool {
  let latest = snapshot
    .library
    .map(|status| (snapshot.server_pid, status.revision));
  if latest.is_some()
    && *library != latest
    && let Ok(tracks) = fetch_library(socket)
  {
    *library = latest;
    if output.send(Update::Library(tracks)).is_err() {
      return false;
    }
  }
  output.send(Update::State(snapshot)).is_ok()
}

fn fetch_library(socket: &Path) -> Result<Vec<Track>> {
  let mut tracks = Vec::new();
  loop {
    let after = tracks.last().map(|track: &Track| track.path.clone());
    let Response::Library { tracks: page, more } = ipc::send(socket, Command::Library { after })?
    else {
      bail!("server did not return the library");
    };
    let done = !more || page.is_empty();
    tracks.extend(page);
    if done {
      return Ok(tracks);
    }
  }
}

use std::{path::PathBuf, sync::mpsc, thread};

use anyhow::{Context, Result, bail};
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::{
  layout::{Constraint, Layout},
  text::{Line, Span},
  widgets::{Gauge, Paragraph},
};

use super::{
  FRAME_INTERVAL, Screen, dialogs,
  display::{Palette, clean, minutes},
  has_terminal,
  state::InfoDialog,
};
use crate::{
  engine::{Engine, Event as PlaybackEvent},
  media,
};

pub fn play_file(path: PathBuf) -> Result<()> {
  let mut engine = Engine::start()?;
  let entry = engine.open(path.to_str().context("expected a UTF-8 path")?)?;
  let mut screen = has_terminal().then(Screen::enter).transpose()?;
  let palette = Palette::new();
  let metadata = screen.as_ref().map(|_| {
    let (send, receive) = mpsc::channel();
    let path = path.clone();
    thread::spawn(move || {
      let _ = send.send(media::inspect(&path));
    });
    receive
  });
  let mut details = InfoDialog::new(path);
  let mut show_details = false;
  let mut loaded = false;
  let mut paused = false;
  let mut position = 0.0;
  let mut duration = 0.0;
  loop {
    while let Some(event) = engine.poll() {
      match event {
        PlaybackEvent::Loaded => loaded = true,
        PlaybackEvent::Position(value) => position = value,
        PlaybackEvent::Duration(value) => duration = value,
        PlaybackEvent::Finished(id) if id == entry => return Ok(()),
        PlaybackEvent::Failed(id, message) if id == entry => {
          bail!("{}: {message}", details.path.display());
        }
        PlaybackEvent::Shutdown => bail!("audio engine shut down"),
        _ => {}
      }
    }
    let Some(screen) = &mut screen else {
      thread::sleep(FRAME_INTERVAL);
      continue;
    };
    if let Some(info) = metadata.as_ref().and_then(|result| result.try_recv().ok()) {
      details.info = Some(info);
    }
    screen.0.draw(|frame| {
      let area = frame.area();
      let [heading, track, progress, keys, _] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(0),
      ])
      .areas(area);
      let status = if !loaded {
        "Opening"
      } else if paused {
        "Paused"
      } else {
        "Playing"
      };
      let filename = details
        .path
        .file_name()
        .unwrap_or(details.path.as_os_str())
        .to_string_lossy();
      let title = details
        .info
        .as_ref()
        .and_then(|info| info.title.as_deref())
        .unwrap_or(&filename);
      frame.render_widget(
        Line::from(vec![
          Span::styled("Cratewave", palette.accent()),
          Span::raw(format!("   {status}")),
        ]),
        heading,
      );
      frame.render_widget(Paragraph::new(clean(title)), track);
      let ratio = if duration > 0.0 {
        (position / duration).clamp(0.0, 1.0)
      } else {
        0.0
      };
      let total = if duration > 0.0 {
        minutes(duration)
      } else {
        "--:--".to_owned()
      };
      frame.render_widget(
        Gauge::default()
          .ratio(ratio)
          .gauge_style(palette.accent())
          .label(format!("{} / {total}", minutes(position))),
        progress,
      );
      frame.render_widget(
        Paragraph::new("Space Play/pause   ← → Seek   i Info   q Quit").style(palette.muted()),
        keys,
      );
      if show_details {
        dialogs::draw_file_info(frame, area, &mut details, &palette);
      }
    })?;
    if event::poll(FRAME_INTERVAL)?
      && let Event::Key(key) = event::read()?
      && key.kind != KeyEventKind::Release
    {
      match key.code {
        KeyCode::Char('q') => return Ok(()),
        KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => return Ok(()),
        KeyCode::Char('i') => show_details = !show_details,
        KeyCode::Esc if show_details => show_details = false,
        code if show_details => details.key(code),
        KeyCode::Char(' ') => {
          paused = !paused;
          engine.property(c"pause", if paused { "yes" } else { "no" })?;
        }
        KeyCode::Left if loaded => engine.command(&["seek", "-5", "relative"])?,
        KeyCode::Right if loaded => engine.command(&["seek", "5", "relative"])?,
        _ => {}
      }
    }
  }
}

use std::env;

use player_core::{Filter, Repeat};
use player_protocol::{Playback, Snapshot};
use ratatui::{
  Frame,
  layout::{Constraint, Layout, Rect, Size},
  style::{Color, Modifier, Style},
  text::{Line, Span},
  widgets::{List, ListItem, Paragraph, Wrap},
};

use super::{
  art::Artwork,
  catalog::Row,
  dialogs,
  spectrum::{Spectrum, SpectrumMode},
  state::{Tab, View},
  waveform::Waveform,
};
use crate::player::title;

const MIN_COVER: Size = Size::new(8, 4);
/// Title, metadata and the blank row under the cover.
const DETAILS_HEIGHT: u16 = 5;

#[derive(Default)]
pub(super) struct Areas {
  pub(super) list: Rect,
  pub(super) wave: Rect,
}

pub(super) struct Palette {
  pub(super) color: bool,
  nerd: bool,
}

impl Palette {
  pub(super) fn new() -> Self {
    Self {
      color: env::var_os("NO_COLOR").is_none(),
      nerd: env::var_os("MUSIC_ICONS").is_some_and(|value| value == "nerd"),
    }
  }

  fn icon(&self, nerd: &'static str, unicode: &'static str) -> &'static str {
    if self.nerd { nerd } else { unicode }
  }

  pub(super) fn accent(&self) -> Style {
    if self.color {
      Style::default().fg(Color::Rgb(106, 228, 190))
    } else {
      Style::default().add_modifier(Modifier::BOLD)
    }
  }

  pub(super) fn muted(&self) -> Style {
    Style::default().add_modifier(Modifier::DIM)
  }

  pub(super) fn selection(&self) -> Style {
    if self.color {
      Style::default()
        .bg(Color::Rgb(35, 59, 57))
        .fg(Color::White)
        .add_modifier(Modifier::BOLD)
    } else {
      Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
    }
  }
}

pub(super) fn draw(
  frame: &mut Frame,
  view: &mut View,
  state: Option<&Snapshot>,
  art: &mut Artwork,
) -> Areas {
  let area = frame.area();
  let area = Rect::new(
    area.x + u16::from(area.width >= 32) * 2,
    area.y,
    area.width.saturating_sub(u16::from(area.width >= 32) * 4),
    area.height,
  );
  let palette = Palette::new();
  let modal = view.modal();
  let compact = area.width < 72 || area.height < 12;
  let visualizing = view.spectrum.is_some();
  let wave_height = match area.height {
    0..=6 => 0,
    _ if visualizing || area.height < 16 => 2,
    _ => (area.height / 4).clamp(3, 8),
  };
  let control_height = match area.height {
    0..=6 => 0,
    _ if area.width < 68 => 2,
    _ => 1,
  };
  let [header, body, controls, timeline, footer] = Layout::vertical([
    Constraint::Length(if area.height >= 15 && !visualizing {
      2
    } else {
      1
    }),
    Constraint::Min(0),
    Constraint::Length(control_height),
    Constraint::Length(wave_height),
    Constraint::Length(1),
  ])
  .areas(area);
  let [list, details] = if compact {
    [body, Rect::default()]
  } else {
    Layout::horizontal([Constraint::Percentage(60), Constraint::Percentage(40)])
      .spacing(3)
      .areas(body)
  };

  let mut heading = vec![Span::styled(
    "Cratewave",
    palette.accent().add_modifier(Modifier::BOLD),
  )];
  if view.direct {
    heading.push(Span::styled("   Single file", palette.muted()));
  }
  if view.disconnected {
    heading.push(Span::raw("  ·  Disconnected"));
  } else if let Some(state) = state {
    if control_height == 0 {
      heading.push(Span::styled(
        format!("   {}", playback(state.playback)),
        palette.muted(),
      ));
    }
    if compact
      && !view.direct
      && view.spectrum.is_none()
      && let Some(path) = state.current.and_then(|index| state.tracks.get(index))
    {
      heading.push(Span::raw(format!(
        "  {}",
        clean(&title(&state.media, path))
      )));
    }
    if view.server_update && !compact {
      let server = state.server_version.as_deref().unwrap_or("unknown");
      let client = env!("CARGO_PKG_VERSION");
      heading.push(Span::styled(
        format!("   Server {server} · Client {client} · Different builds"),
        palette.accent(),
      ));
    }
  } else {
    heading.push(Span::raw("  ·  Connecting"));
  }
  frame.render_widget(Paragraph::new(Line::from(heading)), header);
  let list = if let Some(spectrum) = &view.spectrum {
    draw_spectrum(frame, body, spectrum, view.spectrum_mode, state, &palette);
    Rect::default()
  } else if view.direct {
    if let Some(state) = state {
      draw_details(frame, state, body, art, modal, &palette);
    }
    Rect::default()
  } else {
    if let Some(state) = state
      && !details.is_empty()
    {
      draw_details(frame, state, details, art, modal, &palette);
    }
    draw_list(frame, view, state, list, &palette)
  };
  if let Some(state) = state {
    draw_controls(frame, state, controls, view.direct, &palette);
  }
  let wave = state.map_or(Rect::default(), |state| {
    draw_timeline(frame, state, view.position(state), timeline, &palette)
  });

  let (footer_text, scroll) = if let Some(prompt) = &view.prompt {
    let line = Line::from(format!(
      "{}  {}▏",
      prompt.input.label(),
      clean(&prompt.text)
    ));
    let scroll = line.width().saturating_sub(usize::from(footer.width));
    (line, u16::try_from(scroll).unwrap_or(u16::MAX))
  } else if let Some(notice) = view
    .notice
    .as_deref()
    .or_else(|| state.and_then(|state| state.error.as_deref()))
  {
    (Line::from(format!("{}  ·  ? help", clean(notice))), 0)
  } else if view.server_update {
    (
      Line::from("cratewave restart   ·   Server is running a different build"),
      0,
    )
  } else {
    let keys: &[(_, _)] = if view.spectrum.is_some() {
      &[
        ("m", "Switch view"),
        ("v / Esc", "Back"),
        ("Space", "Play/pause"),
        ("?", "Keys"),
      ]
    } else if view.direct {
      &[
        ("v", "Spectrum"),
        ("Space", "Play/pause"),
        ("+ / −", "Volume"),
        ("i", "Info"),
        ("?", "Keys"),
      ]
    } else if view.tab == Tab::Library {
      &[
        ("Enter", "Open"),
        ("Esc", "Back"),
        ("/", "Search"),
        ("Tab", "Playlists"),
        ("?", "Keys"),
      ]
    } else if view.tab == Tab::Playlists {
      &[
        ("v", "Spectrum"),
        ("Enter", "Open"),
        ("d", "Remove list"),
        ("Tab", "Tracks"),
        ("?", "Keys"),
      ]
    } else {
      &[
        ("v", "Spectrum"),
        ("Space", "Play/pause"),
        ("a", "Add"),
        ("i", "Info"),
        ("c", "Copy"),
        ("?", "Keys"),
      ]
    };
    (
      Line::from(
        keys
          .iter()
          .flat_map(|&(key, label)| {
            [
              Span::styled(key, palette.accent()),
              Span::raw(format!(" {label}    ")),
            ]
          })
          .collect::<Vec<_>>(),
      ),
      0,
    )
  };
  frame.render_widget(Paragraph::new(footer_text).scroll((0, scroll)), footer);
  if view.help {
    dialogs::draw_help(frame, area, view, &palette);
  }
  if let Some(editor) = &view.equalizer {
    dialogs::draw_equalizer(frame, area, editor, &palette);
  }
  if let (Some(editor), Some(state)) = (&view.effects, state) {
    dialogs::draw_effects(frame, area, editor, state.effects, &palette);
  }
  if let Some(dialog) = &mut view.info_dialog {
    dialogs::draw_file_info(frame, area, dialog, &palette);
  }
  if let Some(dialog) = &mut view.playlist_dialog {
    dialogs::draw_playlist_dialog(frame, area, dialog, &palette);
  }
  Areas { list, wave }
}

fn draw_spectrum(
  frame: &mut Frame,
  area: Rect,
  spectrum: &Spectrum,
  mode: SpectrumMode,
  state: Option<&Snapshot>,
  palette: &Palette,
) {
  let track = state.and_then(|state| {
    let path = state.current.and_then(|index| state.tracks.get(index))?;
    Some(title(&state.media, path))
  });
  let subtitle = if spectrum.status().is_empty() {
    track
  } else {
    Some(spectrum.status().to_owned())
  };
  let [heading, canvas] = Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).areas(area);
  let mut heading_spans = vec![Span::styled(
    mode.title(),
    palette.accent().add_modifier(Modifier::BOLD),
  )];
  if let Some(subtitle) = subtitle {
    heading_spans.push(Span::styled(
      format!("   {}", clean(&subtitle)),
      palette.muted(),
    ));
  }
  frame.render_widget(Paragraph::new(Line::from(heading_spans)), heading);
  if canvas.height >= 5 && canvas.width >= 12 {
    spectrum.draw(frame, canvas, mode, palette.color);
  } else {
    frame.render_widget(
      Paragraph::new("Enlarge the terminal to see the spectrum")
        .centered()
        .style(palette.muted()),
      canvas,
    );
  }
}

fn draw_list(
  frame: &mut Frame,
  view: &mut View,
  state: Option<&Snapshot>,
  area: Rect,
  palette: &Palette,
) -> Rect {
  let items: Vec<ListItem> = state.map_or_else(Vec::new, |state| match view.tab {
    Tab::Playlists => state
      .playlists
      .iter()
      .map(|(name, count)| {
        ListItem::new(Line::from(vec![
          Span::styled(
            if state.active_playlist.as_ref() == Some(name) {
              "● "
            } else {
              "  "
            },
            palette.accent(),
          ),
          Span::raw(clean(name)),
          Span::styled(format!("  ({count})"), palette.muted()),
        ]))
      })
      .collect(),
    Tab::Library => view
      .catalog
      .rows()
      .iter()
      .map(|row| match row {
        Row::Group { name, detail } => ListItem::new(Line::from(vec![
          Span::raw(clean(name)),
          Span::styled(format!("  {}", clean(detail)), palette.muted()),
        ])),
        Row::Track(index) => track_item(view, state, *index, palette),
      })
      .collect(),
    Tab::Queue => view
      .visible(state)
      .into_iter()
      .map(|index| track_item(view, state, index, palette))
      .collect(),
  });
  let tabs = match view.tab {
    Tab::Queue => "[Queue]  Library  Playlists",
    Tab::Library => "Queue  [Library]  Playlists",
    Tab::Playlists => "Queue  Library  [Playlists]",
  };
  let count = items.len();
  let query = view.search_text();
  let pending = state
    .and_then(|state| state.library)
    .map_or(0, |library| library.pending);
  let label = match view.tab {
    Tab::Library if pending > 0 => format!("  Reading tags · {pending} left"),
    Tab::Library => match view.catalog.location() {
      Some(location) => format!("  {count} · {}", clean(&location)),
      None => format!("  {count} artists"),
    },
    Tab::Queue if !query.is_empty() => format!("  {count}  /{}", clean(query)),
    Tab::Queue => match state.and_then(|state| state.active_playlist.as_deref()) {
      Some(name) => format!("  {count} · {}", clean(name)),
      None => format!("  {count}"),
    },
    Tab::Playlists => format!("  {count}"),
  };
  let [heading, inner] = Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).areas(area);
  frame.render_widget(
    Paragraph::new(Line::from(vec![
      Span::styled(tabs, palette.accent().add_modifier(Modifier::BOLD)),
      Span::styled(label, palette.muted()),
    ])),
    heading,
  );
  if items.is_empty() {
    let message = if state.is_none() {
      "Waiting for player…"
    } else if view.tab == Tab::Playlists {
      "Press s to save the queue as a playlist."
    } else if view.tab == Tab::Queue && !query.is_empty() {
      "No matching tracks."
    } else {
      "Press a to add music or a folder."
    };
    frame.render_widget(Paragraph::new(message).style(palette.muted()), inner);
    return Rect::default();
  }
  let list = List::new(items)
    .highlight_symbol("› ")
    .highlight_style(palette.selection());
  frame.render_stateful_widget(list, inner, &mut view.list);
  inner
}

fn track_item(view: &View, state: &Snapshot, index: usize, palette: &Palette) -> ListItem<'static> {
  let Some(path) = state.tracks.get(index) else {
    return ListItem::new("");
  };
  let current = state.current == Some(index);
  let broken = state.broken.contains_key(path);
  let marker = if current {
    palette.icon("\u{f04b} ", "▶ ")
  } else if broken {
    "✗ "
  } else {
    "  "
  };
  let mut row = vec![Span::styled(marker, palette.accent())];
  if let Some(rating) = state.ratings.get(path) {
    row.push(Span::styled(
      format!("{}{}  ", palette.icon("\u{f005}", "★"), rating),
      palette.accent(),
    ));
  }
  let tags = view.catalog.tags(path);
  let label = match tags.and_then(|tags| tags.title.clone()) {
    Some(title) => title,
    None if current => title(&state.media, path),
    None => path
      .file_name()
      .unwrap_or(path.as_os_str())
      .to_string_lossy()
      .into_owned(),
  };
  let style = if current {
    palette.accent()
  } else if broken {
    palette.muted().add_modifier(Modifier::CROSSED_OUT)
  } else {
    Style::default()
  };
  row.push(Span::styled(clean(&label), style));
  if let Some(artist) = tags.and_then(|tags| tags.artist.as_deref()) {
    row.push(Span::styled(
      format!("  {}", clean(artist)),
      palette.muted(),
    ));
  }
  ListItem::new(Line::from(row))
}

fn draw_details(
  frame: &mut Frame,
  state: &Snapshot,
  area: Rect,
  art: &mut Artwork,
  modal: bool,
  palette: &Palette,
) {
  let name = state
    .current
    .and_then(|index| state.tracks.get(index))
    .map_or_else(
      || "No track selected".to_owned(),
      |path| title(&state.media, path),
    );
  let metadata = [&state.media.artist, &state.media.album]
    .into_iter()
    .flatten()
    .map(String::as_str)
    .collect::<Vec<_>>()
    .join("  ·  ");
  let space = Size::new(area.width, area.height.saturating_sub(DETAILS_HEIGHT));
  let cover_height = if space.width >= MIN_COVER.width && space.height >= MIN_COVER.height {
    art.height(space)
  } else {
    0
  };
  let [heading, cover, details] = Layout::vertical([
    Constraint::Length(1),
    Constraint::Length(if cover_height > 0 {
      cover_height + 1
    } else {
      0
    }),
    Constraint::Min(0),
  ])
  .areas(area);
  frame.render_widget(
    Paragraph::new(Line::styled("Now playing", palette.muted())),
    heading,
  );
  if cover_height > 0 {
    art.draw(frame, cover, modal, palette.color);
  }
  frame.render_widget(
    Paragraph::new(vec![
      Line::styled(clean(&name), palette.accent().add_modifier(Modifier::BOLD)),
      Line::styled(clean(&metadata), palette.muted()),
    ])
    .wrap(Wrap { trim: true }),
    details,
  );
}

fn draw_controls(frame: &mut Frame, state: &Snapshot, area: Rect, direct: bool, palette: &Palette) {
  let (eq, eq_active) = match (state.equalizer, state.filter) {
    (Some(gains), _) => ("Custom", gains.iter().any(|gain| *gain != 0)),
    (None, Filter::Off) => ("Off", false),
    (None, Filter::Bass) => ("Bass", true),
    (None, Filter::Voice) => ("Voice", true),
  };
  let repeat = match state.repeat {
    Repeat::Off => "Off",
    Repeat::Track => "Track",
    Repeat::Queue => "Queue",
  };
  let playing = state.playback == Playback::Playing;
  let item = |icon, label, active| {
    Span::styled(
      format!("{icon}{label}"),
      if active {
        palette.accent()
      } else {
        palette.muted()
      },
    )
  };
  let mut audio = vec![
    item(
      palette.icon(if playing { "\u{f04c} " } else { "\u{f04b} " }, ""),
      playback(state.playback).to_owned(),
      playing,
    ),
    Span::raw("  "),
    item(
      palette.icon("\u{f028} ", ""),
      format!("Vol {:.0}%", state.volume),
      state.volume > 0.0,
    ),
    Span::raw("  "),
    item(palette.icon("\u{f1de} ", ""), format!("EQ {eq}"), eq_active),
  ];
  let effects = match (state.effects.reverb > 0, state.effects.echo > 0) {
    (true, true) => Some("Reverb + Echo"),
    (true, false) => Some("Reverb"),
    (false, true) => Some("Echo"),
    (false, false) => None,
  };
  if let Some(effects) = effects {
    audio.extend([Span::raw("  "), item("", effects.to_owned(), true)]);
  }
  let mut playback_modes = vec![item(
    palette.icon("\u{f01e} ", ""),
    format!("Repeat {repeat}"),
    state.repeat != Repeat::Off,
  )];
  if !direct {
    playback_modes.extend([
      Span::raw("  "),
      item(
        palette.icon("\u{f074} ", ""),
        format!("Shuffle {}", if state.shuffle { "On" } else { "Off" }),
        state.shuffle,
      ),
    ]);
  }
  let lines = if area.height > 1 {
    vec![Line::from(audio), Line::from(playback_modes)]
  } else {
    audio.push(Span::raw("  "));
    audio.extend(playback_modes);
    vec![Line::from(audio)]
  };
  frame.render_widget(Paragraph::new(lines), area);
}

fn draw_timeline(
  frame: &mut Frame,
  state: &Snapshot,
  position: f64,
  area: Rect,
  palette: &Palette,
) -> Rect {
  if area.height < 2 || area.width == 0 {
    return Rect::default();
  }
  let [time, wave] = Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(area);
  let elapsed = minutes(position);
  let total = state
    .duration
    .map(minutes)
    .unwrap_or_else(|| "--:--".to_owned());
  if elapsed.len() + total.len() < usize::from(time.width) {
    let [left, right] =
      Layout::horizontal([Constraint::Min(0), Constraint::Length(total.len() as u16)]).areas(time);
    frame.render_widget(Paragraph::new(elapsed).style(palette.accent()), left);
    frame.render_widget(Paragraph::new(total).style(palette.muted()), right);
  } else {
    frame.render_widget(Paragraph::new(elapsed).style(palette.accent()), time);
  }
  let Some(duration) = state.duration.filter(|duration| *duration > 0.0) else {
    return Rect::default();
  };
  let progress = (position / duration).clamp(0.0, 1.0);
  frame.render_widget(
    Waveform {
      peaks: &state.media.waveform,
      progress,
      played: palette.accent(),
      remaining: palette.muted(),
      playhead: Style::default().add_modifier(Modifier::BOLD),
    },
    wave,
  );
  wave
}

fn playback(state: Playback) -> &'static str {
  match state {
    Playback::Playing => "Playing",
    Playback::Paused => "Paused",
    Playback::Stopped => "Stopped",
  }
}

pub(super) fn clean(text: &str) -> String {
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

pub(super) fn minutes(seconds: f64) -> String {
  let seconds = seconds.max(0.0) as u64;
  format!("{}:{:02}", seconds / 60, seconds % 60)
}

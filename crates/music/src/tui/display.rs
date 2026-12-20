use std::{env, path::Path};

use image::{ImageReader, RgbImage, imageops::FilterType};
use player_core::{EQ_FREQUENCIES, EQ_MAX_GAIN};
use player_protocol::{Playback, Snapshot};
use ratatui::{
  Frame,
  layout::{Constraint, Layout, Rect},
  style::{Color, Modifier, Style},
  text::{Line, Span},
  widgets::{Block, BorderType, Clear, List, ListItem, Paragraph, Wrap},
};

use super::state::{EqEditor, View};
use crate::player::title;

const COVER_WIDTH: u16 = 16;
const COVER_HEIGHT: u16 = 8;

#[derive(Default)]
pub(super) struct Areas {
  pub(super) list: Rect,
  pub(super) wave: Rect,
}

struct Palette {
  color: bool,
}

impl Palette {
  fn accent(&self) -> Style {
    if self.color {
      Style::default().fg(Color::Rgb(106, 228, 190))
    } else {
      Style::default().add_modifier(Modifier::BOLD)
    }
  }

  fn muted(&self) -> Style {
    Style::default().add_modifier(Modifier::DIM)
  }

  fn selection(&self) -> Style {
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
  art: Option<&RgbImage>,
) -> Areas {
  let area = frame.area();
  let area = Rect::new(
    area.x + u16::from(area.width >= 32) * 2,
    area.y,
    area.width.saturating_sub(u16::from(area.width >= 32) * 4),
    area.height,
  );
  let palette = Palette {
    color: env::var_os("NO_COLOR").is_none(),
  };
  let compact = area.width < 72 || area.height < 12;
  let wave_height = if area.height >= 16 {
    3
  } else if area.height >= 7 {
    2
  } else {
    0
  };
  let [header, body, timeline, footer] = Layout::vertical([
    Constraint::Length(if area.height >= 15 { 2 } else { 1 }),
    Constraint::Min(0),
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
    "music",
    palette.accent().add_modifier(Modifier::BOLD),
  )];
  if view.disconnected {
    heading.push(Span::raw("  ·  Disconnected"));
  } else if let Some(state) = state {
    heading.push(Span::styled(
      format!("   {}", playback(state.playback)),
      palette.muted(),
    ));
    if compact && let Some(path) = state.current.and_then(|index| state.tracks.get(index)) {
      heading.push(Span::raw(format!(
        "  {}  ·  {:.0}%",
        clean(&title(&state.media, path)),
        state.volume
      )));
    }
    if view.server_update && !compact {
      heading.push(Span::styled("   Server update available", palette.accent()));
    }
  } else {
    heading.push(Span::raw("  ·  Connecting"));
  }
  frame.render_widget(Paragraph::new(Line::from(heading)), header);
  let list = draw_list(frame, view, state, list, &palette);
  if let Some(state) = state
    && !details.is_empty()
  {
    draw_details(frame, state, details, art, &palette);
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
      Line::from("Different server build   ·   music shutdown, then reopen to update"),
      0,
    )
  } else {
    (
      Line::from(vec![
        Span::styled("Space ", palette.accent()),
        Span::raw("Play    "),
        Span::styled("a ", palette.accent()),
        Span::raw("Add    "),
        Span::styled("s ", palette.accent()),
        Span::raw("Save    "),
        Span::styled("/ ", palette.accent()),
        Span::raw("Search    "),
        Span::styled("? ", palette.accent()),
        Span::raw("Keys    "),
        Span::styled("q ", palette.accent()),
        Span::raw("Detach"),
      ]),
      0,
    )
  };
  frame.render_widget(Paragraph::new(footer_text).scroll((0, scroll)), footer);
  if view.help {
    draw_help(frame, area, &palette);
  }
  if let Some(editor) = &view.equalizer {
    draw_equalizer(frame, area, editor, &palette);
  }
  Areas { list, wave }
}

fn draw_list(
  frame: &mut Frame,
  view: &mut View,
  state: Option<&Snapshot>,
  area: Rect,
  palette: &Palette,
) -> Rect {
  let items: Vec<ListItem> = state.map_or_else(Vec::new, |state| {
    if view.playlists {
      state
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
        .collect()
    } else {
      view
        .visible(state)
        .into_iter()
        .map(|index| {
          let path = &state.tracks[index];
          let current = state.current == Some(index);
          let label = if current {
            title(&state.media, path)
          } else {
            path
              .file_name()
              .unwrap_or(path.as_os_str())
              .to_string_lossy()
              .into_owned()
          };
          ListItem::new(Line::from(vec![
            Span::styled(if current { "▶ " } else { "  " }, palette.accent()),
            Span::styled(
              clean(&label),
              if current {
                palette.accent()
              } else {
                Style::default()
              },
            ),
          ]))
        })
        .collect()
    }
  });
  let tabs = if view.playlists {
    "Queue   [Playlists]"
  } else {
    "[Queue]   Playlists"
  };
  let count = items.len();
  let query = view.search_text();
  let label = if view.playlists || query.is_empty() {
    match state.and_then(|state| state.active_playlist.as_deref()) {
      Some(name) if !view.playlists => format!("  {count} · {}", clean(name)),
      _ => format!("  {count}"),
    }
  } else {
    format!("  {count}  /{}", clean(query))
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
    } else if view.playlists {
      "Press s to save the queue as a playlist."
    } else if !query.is_empty() {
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

fn draw_details(
  frame: &mut Frame,
  state: &Snapshot,
  area: Rect,
  art: Option<&RgbImage>,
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
  let show_cover = art.is_some() && area.width >= COVER_WIDTH && area.height >= COVER_HEIGHT + 6;
  let [heading, cover, details, controls] = Layout::vertical([
    Constraint::Length(1),
    Constraint::Length(if show_cover { COVER_HEIGHT + 1 } else { 0 }),
    Constraint::Min(0),
    Constraint::Length(area.height.saturating_sub(3).min(2)),
  ])
  .areas(area);
  frame.render_widget(
    Paragraph::new(Line::styled("Now playing", palette.muted())),
    heading,
  );
  if let Some(image) = art.filter(|_| show_cover) {
    frame.render_widget(Paragraph::new(art_lines(image, palette.color)), cover);
  }
  frame.render_widget(
    Paragraph::new(vec![
      Line::styled(clean(&name), palette.accent().add_modifier(Modifier::BOLD)),
      Line::styled(clean(&metadata), palette.muted()),
    ])
    .wrap(Wrap { trim: true }),
    details,
  );
  frame.render_widget(
    Paragraph::new(vec![
      Line::raw(format!(
        "Volume {:.0}%   EQ {}",
        state.volume,
        if state.equalizer.is_some() {
          "Custom".to_owned()
        } else {
          format!("{:?}", state.filter)
        }
      )),
      Line::raw(format!(
        "Repeat {:?}{}",
        state.repeat,
        if state.shuffle { "   Shuffle" } else { "" }
      )),
    ])
    .style(palette.muted()),
    controls,
  );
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
  let [time, wave] = Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).areas(area);
  let total = state
    .duration
    .map(minutes)
    .unwrap_or_else(|| "--:--".to_owned());
  frame.render_widget(
    Paragraph::new(Line::from(vec![
      Span::styled(minutes(position), palette.accent()),
      Span::styled(format!("  /  {total}"), palette.muted()),
    ])),
    time,
  );
  let Some(duration) = state.duration.filter(|duration| *duration > 0.0) else {
    return Rect::default();
  };
  let progress = (position / duration).clamp(0.0, 1.0);
  let width = usize::from(wave.width);
  let cursor = (progress * width.saturating_sub(1) as f64).round() as usize;
  let peaks = &state.media.waveform;
  let bars = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
  let spans = (0..width)
    .map(|column| {
      if column == cursor {
        return Span::styled("│", palette.accent().add_modifier(Modifier::BOLD));
      }
      let glyph = if peaks.is_empty() {
        '─'
      } else {
        let start = column * peaks.len() / width;
        let end = (((column + 1) * peaks.len()) / width).max(start + 1);
        let amplitude = peaks[start..end]
          .iter()
          .map(|[low, high]| low.unsigned_abs().max(high.unsigned_abs()))
          .max()
          .unwrap_or(0);
        bars[usize::from(amplitude) * 7 / 32768]
      };
      Span::styled(
        glyph.to_string(),
        if column < cursor {
          palette.accent()
        } else {
          palette.muted()
        },
      )
    })
    .collect::<Vec<_>>();
  frame.render_widget(Paragraph::new(Line::from(spans)), wave);
  wave
}

fn popup(area: Rect, width: u16, height: u16) -> Rect {
  let width = area.width.min(width);
  let height = area.height.min(height);
  Rect::new(
    area.x + (area.width - width) / 2,
    area.y + (area.height - height) / 2,
    width,
    height,
  )
}

fn draw_equalizer(frame: &mut Frame, area: Rect, editor: &EqEditor, palette: &Palette) {
  let popup = popup(area, 48, 9);
  frame.render_widget(Clear, popup);
  let lines = EQ_FREQUENCIES
    .into_iter()
    .zip(editor.gains)
    .enumerate()
    .map(|(band, (frequency, gain))| {
      let style = if editor.band == band {
        palette.selection()
      } else {
        Style::default()
      };
      let slider = (-EQ_MAX_GAIN..=EQ_MAX_GAIN)
        .map(|step| {
          if step == gain {
            '●'
          } else if step == 0 {
            '┼'
          } else {
            '─'
          }
        })
        .collect::<String>();
      Line::styled(format!("{frequency:>5} Hz {slider} {gain:>+3} dB"), style)
    })
    .chain([
      Line::raw(""),
      Line::styled("↑↓ Band   ←→ Gain   0 Reset   Enter Apply", palette.muted()),
    ])
    .collect::<Vec<_>>();
  frame.render_widget(
    Paragraph::new(lines).block(
      Block::bordered()
        .border_type(BorderType::Rounded)
        .title(Line::styled(" Equalizer ", palette.accent())),
    ),
    popup,
  );
}

fn draw_help(frame: &mut Frame, area: Rect, palette: &Palette) {
  let popup = popup(area, 53, 12);
  frame.render_widget(Clear, popup);
  frame.render_widget(Paragraph::new(
    "↑/↓ or j/k  Select        Enter  Play or load\nTab         Queue / lists    /  Filter queue\na           Add files or folders\ns / S       Save playlist / Save as\nd / J/K     Delete / move in queue\nSpace       Play / pause    n/p  Next / previous\n←/→         Seek ±5 s    Home/End Start / end\n+/-         Volume       r/z  Repeat / shuffle\ne           Edit EQ      f    Cycle presets\n? or Esc    Close help       q  Detach"
  ).block(Block::bordered().border_type(BorderType::Rounded).title(Line::styled(" Keys ", palette.accent()))), popup);
}

pub(super) fn load_art(path: &Path) -> Option<RgbImage> {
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
      .resize_exact(
        u32::from(COVER_WIDTH),
        u32::from(COVER_HEIGHT) * 2,
        FilterType::Triangle,
      )
      .into_rgb8(),
  )
}

fn art_lines(image: &RgbImage, color: bool) -> Vec<Line<'static>> {
  (0..COVER_HEIGHT)
    .map(|row| {
      Line::from(
        (0..COVER_WIDTH)
          .map(|column| {
            let [r, g, b] = image.get_pixel(u32::from(column), u32::from(row) * 2).0;
            let [br, bg, bb] = image.get_pixel(u32::from(column), u32::from(row) * 2 + 1).0;
            if color {
              Span::styled(
                "▀",
                Style::default()
                  .fg(Color::Rgb(r, g, b))
                  .bg(Color::Rgb(br, bg, bb)),
              )
            } else {
              Span::raw(if u16::from(r) + u16::from(g) + u16::from(b) > 300 {
                "■"
              } else {
                "·"
              })
            }
          })
          .collect::<Vec<_>>(),
      )
    })
    .collect()
}

fn playback(state: Playback) -> &'static str {
  match state {
    Playback::Playing => "Playing",
    Playback::Paused => "Paused",
    Playback::Stopped => "Stopped",
  }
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

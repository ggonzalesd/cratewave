use player_core::{EQ_FREQUENCIES, EQ_MAX_GAIN, Effects, Space};
use ratatui::{
  Frame,
  layout::{Constraint, Layout, Rect},
  style::{Modifier, Style},
  text::{Line, Span},
  widgets::{Block, BorderType, Clear, List, ListItem, Paragraph, Wrap},
};

use super::{
  display::{Palette, clean, minutes},
  state::{EffectsEditor, EqEditor, InfoDialog, PlaylistDialog, Tab, View},
};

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

pub(super) fn draw_equalizer(frame: &mut Frame, area: Rect, editor: &EqEditor, palette: &Palette) {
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

pub(super) fn draw_effects(
  frame: &mut Frame,
  area: Rect,
  editor: &EffectsEditor,
  applied: Effects,
  palette: &Palette,
) {
  const BAR: usize = 20;
  let effects = editor.effects;
  let bar = |value: u16, min: u16, max: u16| {
    let filled = usize::from(value - min) * BAR / usize::from(max - min);
    format!("{}{}", "━".repeat(filled), "─".repeat(BAR - filled))
  };
  let percent = |value: u8, max: u8| (bar(value.into(), 0, max.into()), format!("{value}%"));
  let space = match effects.space {
    Space::Room => "Room",
    Space::Hall => "Hall",
    Space::Cathedral => "Cathedral",
  };
  let (delay_min, delay_max) = (*Effects::DELAY.start(), *Effects::DELAY.end());
  let rows: [(&str, (String, String)); EffectsEditor::ROWS] = [
    ("Reverb", percent(effects.reverb, 100)),
    (
      "  Space",
      (
        format!("{:BAR$}", "Room · Hall · Cathedral"),
        space.to_owned(),
      ),
    ),
    ("Echo", percent(effects.echo, 100)),
    (
      "  Delay",
      (
        bar(effects.delay, delay_min, delay_max),
        format!("{} ms", effects.delay),
      ),
    ),
    (
      "  Repeats",
      percent(effects.feedback, Effects::MAX_FEEDBACK),
    ),
  ];
  let mut lines: Vec<_> = rows
    .into_iter()
    .enumerate()
    .map(|(index, (label, (control, value)))| {
      let style = if editor.row == index {
        palette.selection()
      } else {
        Style::default()
      };
      Line::styled(format!(" {label:<10}{control:<24}{value:>9} "), style)
    })
    .collect();
  lines.extend([
    Line::styled(
      if effects == applied {
        " Applied"
      } else {
        " Press Enter to hear the changes"
      },
      palette.accent(),
    ),
    Line::styled(" ↑↓ Select  ←→ Adjust  0 Off  Esc Close", palette.muted()),
  ]);
  let popup = popup(area, 47, 9);
  frame.render_widget(Clear, popup);
  frame.render_widget(
    Paragraph::new(lines).block(dialog_block(" Effects ", palette)),
    popup,
  );
}

fn dialog_block<'a>(title: &'a str, palette: &Palette) -> Block<'a> {
  Block::bordered()
    .border_type(BorderType::Rounded)
    .title(Line::styled(title, palette.accent()))
}

pub(super) fn draw_file_info(
  frame: &mut Frame,
  area: Rect,
  dialog: &mut InfoDialog,
  palette: &Palette,
) {
  let area = popup(area, 80, 17);
  frame.render_widget(Clear, area);
  let block = dialog_block(" File information ", palette);
  let [content, hints] =
    Layout::vertical([Constraint::Min(0), Constraint::Length(1)]).areas(block.inner(area));
  frame.render_widget(block, area);
  let field = |label: &str, value: &str| {
    Line::from(vec![
      Span::styled(format!("{label}  "), palette.accent()),
      Span::raw(clean(value)),
    ])
  };
  let filename = dialog
    .path
    .file_name()
    .unwrap_or(dialog.path.as_os_str())
    .to_string_lossy();
  let mut lines = vec![
    field("File", &filename),
    field("Path", &dialog.path.to_string_lossy()),
  ];
  if let Some(info) = &dialog.info {
    let fields = [
      ("Size", info.size.map(|size| format!("{size} bytes"))),
      ("Duration", info.duration.map(minutes)),
      ("Format", info.format.clone()),
      ("Audio codec", info.codec.clone()),
      (
        "Sample rate",
        info.sample_rate.map(|rate| format!("{rate} Hz")),
      ),
      (
        "Channels",
        info.channels.map(|channels| channels.to_string()),
      ),
      ("Title", info.title.clone()),
      ("Artist", info.artist.clone()),
      ("Album", info.album.clone()),
      ("Album artist", info.album_artist.clone()),
      ("Disc", info.disc.clone()),
      ("Track", info.track.clone()),
      ("Date", info.date.clone()),
    ];
    lines.extend(
      fields
        .iter()
        .filter_map(|(label, value)| value.as_ref().map(|value| field(label, value))),
    );
    if let Some(error) = &info.error {
      lines.push(field("Cannot play", error));
    }
  } else {
    lines.push(Line::styled("Reading file information…", palette.muted()));
  }
  let height: usize = lines
    .iter()
    .map(|line| {
      line
        .width()
        .max(1)
        .div_ceil(usize::from(content.width.max(1)))
    })
    .sum();
  let max_scroll = height.saturating_sub(usize::from(content.height));
  dialog.scroll = dialog
    .scroll
    .min(u16::try_from(max_scroll).unwrap_or(u16::MAX));
  frame.render_widget(
    Paragraph::new(lines)
      .wrap(Wrap { trim: false })
      .scroll((dialog.scroll, 0)),
    content,
  );
  frame.render_widget(
    Paragraph::new("↑↓ Scroll   i / Esc Close").style(palette.muted()),
    hints,
  );
}

pub(super) fn draw_playlist_dialog(
  frame: &mut Frame,
  area: Rect,
  dialog: &mut PlaylistDialog,
  palette: &Palette,
) {
  match dialog {
    PlaylistDialog::Copy {
      path,
      destinations,
      selection,
    } => {
      let height = u16::try_from(destinations.len().min(9) + 4).unwrap_or(13);
      let area = popup(area, 53, height);
      frame.render_widget(Clear, area);
      let block = dialog_block(" Copy to playlist ", palette);
      let [track, list, hints] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(1),
      ])
      .areas(block.inner(area));
      frame.render_widget(block, area);
      let filename = path
        .file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy();
      frame.render_widget(
        Paragraph::new(clean(&filename)).style(palette.muted()),
        track,
      );
      frame.render_stateful_widget(
        List::new(destinations.iter().map(|name| ListItem::new(clean(name))))
          .highlight_style(palette.selection())
          .highlight_symbol("› "),
        list,
        selection,
      );
      frame.render_widget(
        Paragraph::new("↑↓ Select   Enter Copy   Esc Cancel").style(palette.muted()),
        hints,
      );
    }
    PlaylistDialog::Delete { name } => {
      let area = popup(area, 49, 6);
      frame.render_widget(Clear, area);
      frame.render_widget(
        Paragraph::new(vec![
          Line::styled(clean(name), palette.accent()),
          Line::raw("Audio files stay on disk."),
          Line::raw(""),
          Line::styled("Enter Remove playlist   Esc Cancel", palette.muted()),
        ])
        .block(dialog_block(" Remove playlist? ", palette)),
        area,
      );
    }
  }
}

pub(super) fn draw_help(frame: &mut Frame, area: Rect, view: &mut View, palette: &Palette) {
  let browse = [
    ("Enter", "Open playlist"),
    ("d", "Remove playlist"),
    ("Tab", "Return to tracks"),
  ];
  let tracks = [
    ("Enter", "Play selected track"),
    ("a", "Add files or a folder"),
    ("i", "Inspect the selected file"),
    ("c", "Copy to another playlist"),
    ("0–5", "Clear or set track rating"),
    ("d", "Remove track entry"),
    ("J / K", "Reorder track"),
    ("/", "Search title, artist, album or path"),
    ("Tab", "Browse the library"),
  ];
  let library = [
    ("Enter", "Open artist or album / play"),
    ("Esc", "Go back"),
    ("i / c", "Inspect / copy track"),
    ("0–5", "Clear or set track rating"),
    ("/", "Search title, artist, album or path"),
    ("Tab", "Browse playlists"),
  ];
  let mut playback = vec![
    ("Space", "Play or pause"),
    ("← / →", "Seek by five seconds"),
    ("Home / End", "Jump to start or end"),
  ];
  if view.direct {
    playback.push(("r", "Repeat file"));
  } else {
    playback.extend([
      ("n / p", "Next or previous track · taps group"),
      ("r / z", "Repeat / shuffle"),
    ]);
  }
  let mut rows = vec![("Playback", playback.as_slice())];
  let return_label = if view.direct {
    "Return to the file"
  } else {
    "Return to the library"
  };
  let quit_label = if view.direct {
    "Close player"
  } else {
    "Detach"
  };
  let spectrum = [
    ("m", "Switch linear / circular view"),
    ("v / Esc", return_label),
    ("q", quit_label),
  ];
  if view.spectrum.is_some() {
    rows.push(("Live spectrum", spectrum.as_slice()));
  } else if view.direct {
    rows.push((
      "File",
      &[
        ("i", "Inspect file"),
        ("v", "Open live spectrum"),
        ("q", "Close player"),
      ][..],
    ));
  } else {
    rows.push(match view.tab {
      Tab::Playlists => ("Playlists", &browse[..]),
      Tab::Library => ("Library", &library[..]),
      Tab::Queue => ("Tracks", &tracks[..]),
    });
    rows.push((
      "General",
      &[
        ("↑↓ / j / k", "Select"),
        ("s / S", "Save / save as"),
        ("v", "Open live spectrum"),
        ("q", "Detach"),
      ][..],
    ));
  }
  rows.push((
    "Audio",
    &[
      ("+ / −", "Volume"),
      ("e / f", "Edit EQ / cycle presets"),
      ("x", "Reverb and echo"),
    ][..],
  ));
  let lines = rows
    .into_iter()
    .flat_map(|(heading, keys)| {
      std::iter::once(Line::styled(
        heading,
        palette.accent().add_modifier(Modifier::BOLD),
      ))
      .chain(keys.iter().map(|(key, label)| {
        Line::from(vec![
          Span::styled(format!("  {key:12}"), palette.accent()),
          Span::raw(*label),
        ])
      }))
    })
    .collect::<Vec<_>>();
  let area = popup(area, 52, u16::try_from(lines.len() + 3).unwrap_or(u16::MAX));
  frame.render_widget(Clear, area);
  let block = dialog_block(" Keys ", palette);
  let [content, hints] =
    Layout::vertical([Constraint::Min(0), Constraint::Length(1)]).areas(block.inner(area));
  frame.render_widget(block, area);
  let max_scroll = lines.len().saturating_sub(usize::from(content.height));
  view.help_scroll = view
    .help_scroll
    .min(u16::try_from(max_scroll).unwrap_or(u16::MAX));
  frame.render_widget(Paragraph::new(lines).scroll((view.help_scroll, 0)), content);
  frame.render_widget(
    Paragraph::new("↑↓ Scroll   ? / Esc Close").style(palette.muted()),
    hints,
  );
}

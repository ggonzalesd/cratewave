use std::ops::Range;

use ratatui::{buffer::Buffer, layout::Rect, style::Style, widgets::Widget};

const BRAILLE_BASE: u32 = 0x2800;
const DOTS_PER_ROW: usize = 4;
const DOTS: [[u8; DOTS_PER_ROW]; 2] = [[1, 2, 4, 64], [8, 16, 32, 128]];

pub(super) struct Waveform<'a> {
  pub peaks: &'a [[i16; 2]],
  pub progress: f64,
  pub played: Style,
  pub remaining: Style,
  pub playhead: Style,
}

impl Widget for Waveform<'_> {
  fn render(self, area: Rect, buffer: &mut Buffer) {
    if area.is_empty() {
      return;
    }
    let width = usize::from(area.width);
    let height = usize::from(area.height);
    let cursor = (self.progress * (width - 1) as f64).round() as usize;
    let middle = height * DOTS_PER_ROW / 2;
    // Keep a common scale across the track so quiet sections are visible at any terminal height.
    let peak = self
      .peaks
      .iter()
      .flatten()
      .map(|sample| sample.unsigned_abs())
      .max();
    let scale = usize::from(peak.unwrap_or(0).max(1));
    for column in 0..width {
      let ranges =
        [column * 2, column * 2 + 1].map(|strip| self.dot_range(strip, width * 2, middle, scale));
      for row in 0..height {
        let cell = &mut buffer[(area.x + column as u16, area.y + row as u16)];
        if column == cursor {
          cell.set_char('│').set_style(self.playhead);
          continue;
        }
        let dots = dots_in_row(&ranges, row);
        if dots != 0 {
          let symbol = char::from_u32(BRAILLE_BASE + u32::from(dots)).unwrap_or(' ');
          let style = if column < cursor {
            self.played
          } else {
            self.remaining
          };
          cell.set_char(symbol).set_style(style);
        } else if row == height / 2 {
          cell.set_char('─').set_style(self.remaining);
        }
      }
    }
  }
}

impl Waveform<'_> {
  fn dot_range(&self, strip: usize, strips: usize, middle: usize, scale: usize) -> Range<usize> {
    if self.peaks.is_empty() {
      return middle..middle;
    }
    let start = strip * self.peaks.len() / strips;
    let end = ((strip + 1) * self.peaks.len() / strips).max(start + 1);
    let [low, high] = self.peaks[start..end]
      .iter()
      .fold([0, 0], |[low, high], &[min, max]| {
        [low.min(min), high.max(max)]
      });
    let above = (usize::from(high.unsigned_abs()) * middle).div_ceil(scale);
    let below = (usize::from(low.unsigned_abs()) * middle).div_ceil(scale);
    middle - above..middle + below
  }
}

fn dots_in_row(ranges: &[Range<usize>; 2], row: usize) -> u8 {
  let mut mask = 0;
  for (range, bits) in ranges.iter().zip(DOTS) {
    for (dot, bit) in bits.into_iter().enumerate() {
      if range.contains(&(row * DOTS_PER_ROW + dot)) {
        mask |= bit;
      }
    }
  }
  mask
}

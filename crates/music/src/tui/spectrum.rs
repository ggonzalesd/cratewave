use std::{
  f64::consts::{PI, TAU},
  time::{Duration, Instant},
};

use crossterm::terminal;
use ratatui::{
  Frame,
  layout::Rect,
  style::Color,
  symbols::Marker,
  widgets::canvas::{Canvas, Circle, Line},
};

pub(super) const FRAME_INTERVAL: Duration = Duration::from_millis(33);
const BANDS: usize = 32;
const RING_RADIUS: f64 = 0.55;

pub(super) struct Demo {
  started_at: Instant,
  cell_aspect: f64,
}

impl Demo {
  pub(super) fn new() -> Self {
    let mut demo = Self {
      started_at: Instant::now(),
      cell_aspect: 0.5,
    };
    demo.resize();
    demo
  }

  pub(super) fn resize(&mut self) {
    if let Ok(size) = terminal::window_size()
      && size.width > 0
      && size.height > 0
      && size.columns > 0
      && size.rows > 0
    {
      self.cell_aspect = (f64::from(size.width) / f64::from(size.columns))
        / (f64::from(size.height) / f64::from(size.rows));
    }
  }

  pub(super) fn draw(&self, frame: &mut Frame, area: Rect, color: bool) {
    let width = f64::from(area.width) * self.cell_aspect;
    let height = f64::from(area.height);
    let radius = width.min(height) * 0.46;
    let x = width / (2.0 * radius);
    let y = height / (2.0 * radius);
    let [ring, bar, peak] = if color {
      [
        Color::Rgb(66, 122, 109),
        Color::Rgb(106, 228, 190),
        Color::Rgb(224, 255, 244),
      ]
    } else {
      [Color::Reset; 3]
    };
    let levels = demo_levels(self.started_at.elapsed().as_secs_f64());
    let canvas = Canvas::default()
      .marker(Marker::Braille)
      .background_color(Color::Reset)
      .x_bounds([-x, x])
      .y_bounds([-y, y])
      .paint(|context| {
        context.draw(&Circle {
          x: 0.0,
          y: 0.0,
          radius: RING_RADIUS,
          color: ring,
        });

        for (index, level) in levels.into_iter().enumerate() {
          let angle = -PI / 2.0 + PI * (index as f64 + 0.5) / BANDS as f64;
          let (dy, dx) = angle.sin_cos();
          for dx in [dx, -dx] {
            let tip = RING_RADIUS + (1.0 - RING_RADIUS) * level;
            let cap = (tip - 0.06).max(RING_RADIUS);
            context.draw(&Line::new(
              dx * RING_RADIUS,
              dy * RING_RADIUS,
              dx * cap,
              dy * cap,
              bar,
            ));
            context.draw(&Line::new(
              dx * cap,
              dy * cap,
              dx * tip,
              dy * tip,
              if level > 0.55 { peak } else { bar },
            ));
          }
        }
      });
    frame.render_widget(canvas, area);
  }
}

fn demo_levels(seconds: f64) -> [f64; BANDS] {
  // Each beat starts at full intensity and decays. The three envelopes
  // give the bass, mids and treble different rhythms and decay times.
  let kick = (-5.0 * (seconds * 2.0).fract()).exp();
  let snare = (-4.0 * (seconds + 0.5).fract()).exp();
  let hats = (-6.0 * (seconds * 4.0).fract()).exp();
  std::array::from_fn(|index| {
    let band = index as f64 / (BANDS - 1) as f64;
    let bass = 0.84 * kick * (1.0 - band).powi(4);
    let mids = 0.58 * snare * (-22.0 * (band - 0.48).powi(2)).exp();
    let treble = 0.48 * hats * band.powi(3);
    let texture = 0.83 + 0.17 * (TAU * (band * 7.0 - seconds)).cos();
    ((0.1 + bass + mids + treble) * texture).clamp(0.0, 1.0)
  })
}

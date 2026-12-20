use std::{
  f64::consts::TAU,
  time::{Duration, Instant},
};

use crossterm::terminal;
use player_protocol::{Playback, Snapshot};
use ratatui::{
  Frame,
  layout::Rect,
  style::Color,
  symbols::Marker,
  widgets::canvas::{Canvas, Context, Line},
};

#[cfg(pipewire)]
use crate::{capture::Capture, spectrum_analysis::BANDS};
#[cfg(not(pipewire))]
const BANDS: usize = 32;

pub(super) const FRAME_INTERVAL: Duration = Duration::from_millis(25);
const SEGMENTS: usize = 240;

#[derive(Clone, Copy, Default)]
struct Spring {
  value: f64,
  velocity: f64,
}

impl Spring {
  fn step(&mut self, target: f64, dt: f64, stiffness: f64, damping: f64) {
    self.velocity += (stiffness * (target - self.value) - damping * self.velocity) * dt;
    self.value += self.velocity * dt;
  }
}

pub(super) struct Spectrum {
  last_update: Instant,
  cell_aspect: f64,
  contour: [Spring; BANDS],
  echo: [Spring; BANDS],
  pulse: Spring,
  #[cfg(pipewire)]
  capture: Option<(u32, Capture)>,
  status: &'static str,
}

impl Spectrum {
  pub(super) fn new() -> Self {
    let mut spectrum = Self {
      last_update: Instant::now(),
      cell_aspect: 0.5,
      contour: [Spring::default(); BANDS],
      echo: [Spring::default(); BANDS],
      pulse: Spring::default(),
      #[cfg(pipewire)]
      capture: None,
      status: "",
    };
    spectrum.resize();
    spectrum
  }

  pub(super) fn resize(&mut self) {
    self.cell_aspect = terminal::window_size()
      .ok()
      .filter(|size| size.width > 0 && size.height > 0 && size.columns > 0 && size.rows > 0)
      .map_or(0.5, |size| {
        (f64::from(size.width) / f64::from(size.columns))
          / (f64::from(size.height) / f64::from(size.rows))
      });
  }

  pub(super) fn status(&self) -> &'static str {
    self.status
  }

  pub(super) fn update(&mut self, state: Option<&Snapshot>) {
    let playing = state.filter(|state| state.playback == Playback::Playing);
    let pid = playing.and_then(|state| state.server_pid);
    #[cfg(pipewire)]
    let bands = {
      if self.capture.as_ref().map(|(pid, _)| *pid) != pid {
        self.capture = pid.and_then(|pid| Capture::start(pid).map(|capture| (pid, capture)));
      }
      self
        .capture
        .as_ref()
        .and_then(|(_, capture)| capture.bands())
    };
    #[cfg(not(pipewire))]
    let bands: Option<[f32; BANDS]> = None;
    self.status = match (cfg!(pipewire), playing, pid, bands) {
      (false, _, _, _) => "PipeWire capture unavailable in this build",
      (_, None, _, _) => "",
      (_, Some(_), None, _) => "Server update required for live spectrum",
      (_, _, _, None) => "Waiting for the player's PipeWire audio",
      _ => "",
    };

    #[cfg(pipewire)]
    let levels = bands.unwrap_or_default().map(f64::from);
    #[cfg(not(pipewire))]
    let levels = [0.0_f64; BANDS];
    let bass = levels[..7].iter().sum::<f64>() / 7.0;
    let now = Instant::now();
    let elapsed = now.duration_since(self.last_update).as_secs_f64().min(0.10);
    self.last_update = now;
    // Small integration steps keep the underdamped spring stable after a slow frame.
    let steps = (elapsed / 0.008).ceil().max(1.0) as u32;
    let dt = elapsed / f64::from(steps);
    for _ in 0..steps {
      self.pulse.step(bass, dt, 380.0, 23.0);
      for index in 0..BANDS {
        let before = levels[index.saturating_sub(1)];
        let after = levels[(index + 1).min(BANDS - 1)];
        let target = (before + 3.0 * levels[index] + after) / 5.0;
        self.contour[index].step(target, dt, 540.0, 25.0);
        self.echo[index].step(self.contour[index].value, dt, 175.0, 15.0);
      }
    }
  }

  pub(super) fn draw(&self, frame: &mut Frame, area: Rect, color: bool) {
    let width = f64::from(area.width) * self.cell_aspect;
    let height = f64::from(area.height);
    let diameter = width.min(height) * 0.92;
    let x = width / diameter;
    let y = height / diameter;
    let canvas = Canvas::default()
      .marker(Marker::Braille)
      .background_color(Color::Reset)
      .x_bounds([-x, x])
      .y_bounds([-y, y])
      .paint(|context| {
        let pulse = self.pulse.value.clamp(-0.15, 1.2);
        let outer = |angle| {
          let level = sample(&self.contour, angle);
          0.54 + 0.13 * pulse + 0.26 * level
        };
        let primary = |angle| {
          if color {
            let glow = sample(&self.contour, angle).clamp(0.0, 1.0);
            Color::Rgb(
              (90.0 + 133.0 * glow) as u8,
              (212.0 + 43.0 * glow) as u8,
              (183.0 + 67.0 * glow) as u8,
            )
          } else {
            Color::Reset
          }
        };
        if self.echo.iter().any(|band| band.value > 0.025) {
          let trailing = |angle| 0.47 + 0.27 * sample(&self.echo, angle + 0.13);
          let tint = if color {
            Color::Rgb(121, 86, 173)
          } else {
            Color::Reset
          };
          stroke(context, trailing, |_| tint);
        }
        stroke(context, outer, primary);
      });
    frame.render_widget(canvas, area);
  }
}

fn sample(bands: &[Spring; BANDS], angle: f64) -> f64 {
  // Bass starts at the bottom. Both sides curve towards the treble at the top.
  let band = (1.0 + angle.sin()) * 0.5 * (BANDS - 1) as f64;
  let index = band.floor() as usize;
  let t = band.fract();
  let a = bands[index.saturating_sub(1)].value;
  let b = bands[index].value;
  let c = bands[(index + 1).min(BANDS - 1)].value;
  let d = bands[(index + 2).min(BANDS - 1)].value;
  let curve =
    b + 0.5 * t * (c - a + t * (2.0 * a - 5.0 * b + 4.0 * c - d + t * (3.0 * (b - c) + d - a)));
  curve.clamp(-0.2, 1.15)
}

fn stroke(context: &mut Context<'_>, radius: impl Fn(f64) -> f64, color: impl Fn(f64) -> Color) {
  let mut previous = (radius(0.0), 0.0);
  for segment in 1..=SEGMENTS {
    let angle = TAU * segment as f64 / SEGMENTS as f64;
    let (sin, cos) = angle.sin_cos();
    let r = radius(angle);
    let next = (r * cos, r * sin);
    context.draw(&Line::new(
      previous.0,
      previous.1,
      next.0,
      next.1,
      color(angle),
    ));
    previous = next;
  }
}

#[cfg(any(pipewire, test))]
use std::{f32::consts::TAU, ops::Range};

pub const BANDS: usize = 32;
pub const MIN_HZ: f32 = 35.0;
pub const MAX_HZ: f32 = 15_000.0;
pub const MIN_DB: f32 = -62.0;
pub const MAX_DB: f32 = -6.0;
#[cfg(any(pipewire, test))]
pub const SAMPLE_RATE: u32 = 48_000;
#[cfg(any(pipewire, test))]
pub const WINDOW: usize = 4096;
#[cfg(any(pipewire, test))]
pub type Bands = [f32; BANDS];

#[cfg(any(pipewire, test))]
pub struct Analyzer {
  input: Vec<(usize, f32)>,
  twiddles: Vec<(f32, f32)>,
  bins: Vec<Range<usize>>,
  fft: Vec<(f32, f32)>,
  power: Vec<f32>,
}

#[cfg(any(pipewire, test))]
impl Analyzer {
  pub fn new() -> Self {
    let input = (0..WINDOW)
      .map(|index| {
        let reversed = index.reverse_bits() >> (usize::BITS - WINDOW.ilog2());
        let hann = 0.5 - 0.5 * (TAU * index as f32 / WINDOW as f32).cos();
        (reversed, hann)
      })
      .collect();
    let twiddles = (0..WINDOW / 2)
      .map(|bin| {
        let (sin, cos) = (-TAU * bin as f32 / WINDOW as f32).sin_cos();
        (cos, sin)
      })
      .collect();
    let edge = |band| {
      let frequency = MIN_HZ * (MAX_HZ / MIN_HZ).powf(band as f32 / BANDS as f32);
      (frequency * WINDOW as f32 / SAMPLE_RATE as f32).round() as usize
    };
    Self {
      input,
      twiddles,
      bins: (0..BANDS)
        .map(|band| edge(band)..edge(band + 1).max(edge(band) + 1))
        .collect(),
      fft: vec![(0.0, 0.0); WINDOW],
      power: vec![0.0; WINDOW / 2],
    }
  }

  pub fn analyze(&mut self, stereo: &[[f32; 2]; WINDOW]) -> Bands {
    self.power.fill(0.0);
    for channel in 0..2 {
      for (&(reversed, weight), frame) in self.input.iter().zip(stereo) {
        let sample = frame[channel];
        self.fft[reversed] = (
          if sample.is_finite() {
            sample * weight
          } else {
            0.0
          },
          0.0,
        );
      }
      // Iterative radix-2 FFT. The windowed input is already in bit-reversed order.
      for stage in 1..=WINDOW.ilog2() {
        let width = 1 << stage;
        for block in self.fft.chunks_exact_mut(width) {
          let (even, odd) = block.split_at_mut(width / 2);
          for (index, ((real, imag), (odd_real, odd_imag))) in even.iter_mut().zip(odd).enumerate()
          {
            let (cos, sin) = self.twiddles[index * WINDOW / width];
            let rotated_real = cos * *odd_real - sin * *odd_imag;
            let rotated_imag = sin * *odd_real + cos * *odd_imag;
            *odd_real = *real - rotated_real;
            *odd_imag = *imag - rotated_imag;
            *real += rotated_real;
            *imag += rotated_imag;
          }
        }
      }
      for (power, &(real, imag)) in self.power.iter_mut().zip(&self.fft) {
        *power += real * real + imag * imag;
      }
    }
    std::array::from_fn(|band| {
      let peak = self.power[self.bins[band].clone()]
        .iter()
        .copied()
        .fold(0.0_f32, f32::max);
      let amplitude = (peak * 0.5).sqrt() * (4.0 / WINDOW as f32);
      let db = 20.0 * amplitude.max(1e-8).log10();
      ((db - MIN_DB) / (MAX_DB - MIN_DB)).clamp(0.0, 1.0)
    })
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn stereo_spectrum_separates_tones_and_clears_after_silence() {
    let mut analyzer = Analyzer::new();
    let mut samples = Box::new([[0.0; 2]; WINDOW]);
    for (bin, low, high) in [(8, 3, 8), (512, 25, 30)] {
      for (index, frame) in samples.iter_mut().enumerate() {
        let tone = 0.3 * (TAU * bin as f32 * index as f32 / WINDOW as f32).sin();
        *frame = [tone, -tone];
      }
      let bands = analyzer.analyze(&samples);
      let (band, peak) = bands
        .into_iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .unwrap();
      assert!((low..=high).contains(&band), "tone peaked in band {band}");
      assert!(peak > 0.8);
    }
    samples.fill([0.0; 2]);
    assert_eq!(analyzer.analyze(&samples), [0.0; BANDS]);
  }
}

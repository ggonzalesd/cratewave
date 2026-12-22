use std::{
  env,
  path::{Path, PathBuf},
  sync::mpsc::{self, Receiver, Sender, SyncSender},
  thread,
};

use anyhow::Result;
use image::{DynamicImage, ImageReader, RgbImage, imageops::FilterType};
use ratatui::{
  Frame,
  layout::{Rect, Size},
  style::{Color, Style},
  text::{Line, Span},
  widgets::Paragraph,
};
use ratatui_image::{
  Image, Resize,
  picker::{Picker, ProtocolType},
  protocol::Protocol,
};

use super::Update;

const MAX_PIXELS: u32 = 8192;
const MAX_DECODE_BYTES: u64 = 320 * 1024 * 1024;
/// Large scans are reduced once, so resizing the terminal stays fast.
const WORKING_PIXELS: u32 = 1200;

/// Artwork ready to draw at a fixed cell size.
pub(super) enum Art {
  Graphics(Protocol),
  /// Two pixels per cell, for terminals without a graphics protocol.
  Blocks(RgbImage),
}

impl Art {
  fn size(&self) -> Size {
    match self {
      Self::Graphics(protocol) => protocol.size(),
      Self::Blocks(image) => Size::new(image.width() as u16, image.height().div_ceil(2) as u16),
    }
  }
}

#[derive(Clone, PartialEq)]
pub(super) struct Request {
  path: PathBuf,
  space: Size,
  generation: u64,
}

/// Loads artwork on a worker thread and keeps the version that fits the layout.
pub(super) struct Artwork {
  jobs: Sender<Request>,
  path: Option<PathBuf>,
  requested: Option<Request>,
  loaded: Option<(PathBuf, Option<Art>)>,
  generation: u64,
}

/// Asks the terminal which graphics protocol it supports.
///
/// `MUSIC_IMAGES` overrides the result with `blocks`, `kitty`, `sixel` or `iterm2`.
pub(super) fn detect() -> Picker {
  let choice = env::var("MUSIC_IMAGES").unwrap_or_default();
  if choice == "blocks" || env::var_os("NO_COLOR").is_some() {
    return Picker::halfblocks();
  }
  let mut picker = Picker::from_query_stdio().unwrap_or_else(|_| Picker::halfblocks());
  match choice.as_str() {
    "kitty" => picker.set_protocol_type(ProtocolType::Kitty),
    "sixel" => picker.set_protocol_type(ProtocolType::Sixel),
    "iterm2" => picker.set_protocol_type(ProtocolType::Iterm2),
    _ => {}
  }
  picker
}

impl Artwork {
  pub(super) fn start(picker: Picker, output: SyncSender<Update>) -> Result<Self> {
    let (jobs, requests) = mpsc::channel();
    thread::Builder::new()
      .name("music-tui-art".to_owned())
      .spawn(move || prepare(&picker, &requests, &output))?;
    Ok(Self {
      jobs,
      path: None,
      requested: None,
      loaded: None,
      generation: 0,
    })
  }

  pub(super) fn select(&mut self, path: Option<&Path>) {
    if self.path.as_deref() != path {
      self.path = path.map(Path::to_owned);
      self.requested = None;
      self.loaded = None;
    }
  }

  /// Requests a new copy, because clearing the screen can discard images in the terminal.
  pub(super) fn resize(&mut self) {
    self.generation += 1;
  }

  /// Returns true when the artwork on screen changed.
  pub(super) fn accept(&mut self, request: Request, art: Option<Art>) -> bool {
    let current = self.requested.as_ref() == Some(&request);
    if current {
      self.loaded = Some((request.path, art));
    }
    current
  }

  /// Returns the rows the artwork needs within this space, and requests it if necessary.
  pub(super) fn height(&mut self, space: Size) -> u16 {
    let Some(path) = &self.path else {
      return 0;
    };
    let request = Request {
      path: path.clone(),
      space,
      generation: self.generation,
    };
    if self.requested.as_ref() != Some(&request) {
      let _ = self.jobs.send(request.clone());
      self.requested = Some(request);
    }
    match &self.loaded {
      Some((_, Some(art))) => art.size().height.min(space.height),
      // The file is not a readable image.
      Some((_, None)) => 0,
      None => space.height,
    }
  }

  pub(super) fn draw(&self, frame: &mut Frame, area: Rect, modal: bool, color: bool) {
    let Some((_, Some(art))) = &self.loaded else {
      return;
    };
    let size = art.size();
    if size.width > area.width || size.height > area.height {
      // A copy for the new layout is on its way.
      return;
    }
    let area = Rect::new(area.x, area.y, size.width, size.height);
    match art {
      // Sixel and iTerm2 images would cover part of the dialog.
      Art::Graphics(Protocol::Sixel(_) | Protocol::ITerm2(_)) if modal => {}
      Art::Graphics(protocol) => frame.render_widget(Image::new(protocol), area),
      Art::Blocks(image) => frame.render_widget(Paragraph::new(block_lines(image, color)), area),
    }
  }
}

fn prepare(picker: &Picker, requests: &Receiver<Request>, output: &SyncSender<Update>) {
  let mut source: Option<(PathBuf, Option<DynamicImage>)> = None;
  while let Ok(mut request) = requests.recv() {
    if let Some(latest) = requests.try_iter().last() {
      request = latest;
    }
    if source
      .as_ref()
      .is_none_or(|(path, _)| *path != request.path)
    {
      source = Some((request.path.clone(), load(&request.path)));
    }
    let art = source
      .as_ref()
      .and_then(|(_, image)| fit(picker, image.as_ref()?, request.space));
    if output.send(Update::Cover(request, art)).is_err() {
      return;
    }
  }
}

fn load(path: &Path) -> Option<DynamicImage> {
  let mut reader = ImageReader::open(path).ok()?.with_guessed_format().ok()?;
  let mut limits = image::Limits::default();
  limits.max_image_width = Some(MAX_PIXELS);
  limits.max_image_height = Some(MAX_PIXELS);
  limits.max_alloc = Some(MAX_DECODE_BYTES);
  reader.limits(limits);
  let image = reader.decode().ok()?;
  Some(if image.width().max(image.height()) > WORKING_PIXELS {
    image.thumbnail(WORKING_PIXELS, WORKING_PIXELS)
  } else {
    image
  })
}

/// Scales an image to the largest size that keeps its proportions inside the space.
fn fit(picker: &Picker, image: &DynamicImage, space: Size) -> Option<Art> {
  if picker.protocol_type() == ProtocolType::Halfblocks {
    let resized = image.resize(
      u32::from(space.width),
      u32::from(space.height) * 2,
      FilterType::Triangle,
    );
    return Some(Art::Blocks(resized.into_rgb8()));
  }
  picker
    .new_protocol(
      image.clone(),
      space,
      Resize::Scale(Some(FilterType::Triangle)),
    )
    .ok()
    .map(Art::Graphics)
}

fn block_lines(image: &RgbImage, color: bool) -> Vec<Line<'static>> {
  (0..image.height())
    .step_by(2)
    .map(|row| {
      (0..image.width())
        .map(|column| {
          let [r, g, b] = image.get_pixel(column, row).0;
          if !color {
            return Span::raw(if u16::from(r) + u16::from(g) + u16::from(b) > 300 {
              "■"
            } else {
              "·"
            });
          }
          let style = Style::default().fg(Color::Rgb(r, g, b));
          let below = image.get_pixel_checked(column, row + 1);
          Span::styled(
            "▀",
            below.map_or(style, |below| {
              let [r, g, b] = below.0;
              style.bg(Color::Rgb(r, g, b))
            }),
          )
        })
        .collect()
    })
    .collect()
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn large_artwork_loads_and_keeps_its_proportions() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("cover.png");
    // Over 32 MiB once decoded, which used to hide the cover.
    image::RgbaImage::new(4000, 2400).save(&path)?;
    let image = load(&path).expect("a readable cover");
    assert_eq!((image.width(), image.height()), (1200, 720));

    let space = Size::new(40, 20);
    let mut picker = Picker::halfblocks();
    let blocks = fit(&picker, &image, space).expect("a block image");
    assert_eq!(blocks.size(), Size::new(40, 12));

    picker.set_protocol_type(ProtocolType::Kitty);
    let graphics = fit(&picker, &image, space).expect("a kitty image");
    assert!(matches!(graphics, Art::Graphics(Protocol::Kitty(_))));
    assert_eq!(graphics.size(), Size::new(40, 12));
    Ok(())
  }
}

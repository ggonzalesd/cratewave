use std::{
  collections::hash_map::DefaultHasher,
  ffi::{CStr, CString, c_char, c_int},
  fs,
  hash::{Hash, Hasher},
  io::{self, Read},
  path::{Path, PathBuf},
  ptr, slice,
  sync::mpsc::{self, Receiver, Sender},
  thread,
};

use anyhow::{Result, ensure};
use player_protocol::{Media, Track};

use crate::paths::write_atomic;

const BINS: usize = 512;
const COVER_NAMES: [&str; 6] = ["cover", "folder", "front", "album", "albumart", "artwork"];
const COVER_EXTENSIONS: [&str; 6] = ["jpg", "jpeg", "png", "webp", "gif", "bmp"];

pub struct Analyzer {
  jobs: Sender<(u64, PathBuf)>,
  pub results: Receiver<(u64, Media)>,
}

impl Analyzer {
  pub fn start(cache: PathBuf) -> Self {
    let (jobs, requests) = mpsc::channel::<(u64, PathBuf)>();
    let (replies, results) = mpsc::channel();
    thread::spawn(move || {
      while let Ok(mut job) = requests.recv() {
        if let Some(latest) = requests.try_iter().last() {
          job = latest;
        }
        let media = analyze(&job.1, &cache).unwrap_or_default();
        if replies.send((job.0, media)).is_err() {
          break;
        }
      }
    });
    Self { jobs, results }
  }

  pub fn request(&self, serial: u64, path: PathBuf) {
    let _ = self.jobs.send((serial, path));
  }
}

#[derive(Default)]
pub struct FileInfo {
  pub size: Option<u64>,
  pub duration: Option<f64>,
  pub format: Option<String>,
  pub codec: Option<String>,
  pub sample_rate: Option<i32>,
  pub channels: Option<i32>,
  pub title: Option<String>,
  pub artist: Option<String>,
  pub album: Option<String>,
  pub album_artist: Option<String>,
  pub disc: Option<String>,
  pub track: Option<String>,
  pub date: Option<String>,
  pub error: Option<String>,
}

pub fn inspect(path: &Path) -> FileInfo {
  let mut info = FileInfo::default();
  let result = (|| -> Result<()> {
    let metadata = fs::metadata(path)?;
    ensure!(metadata.is_file(), "The path no longer points to a file");
    info.size = Some(metadata.len());
    let path = CString::new(path.as_os_str().as_encoded_bytes())?;
    let mut native = NativeMedia::default();
    // SAFETY: A zero count requests metadata only. The bridge never reads the null bins pointer.
    let status = unsafe { music_media_read(path.as_ptr(), &mut native, ptr::null_mut(), 0) };
    ensure!(status >= 0, "{}", libav_error(status));
    info.duration = (native.duration_us > 0).then_some(native.duration_us as f64 / 1_000_000.0);
    info.sample_rate = (native.sample_rate > 0).then_some(native.sample_rate);
    info.channels = (native.channels > 0).then_some(native.channels);
    info.format = native.text(native.format);
    info.codec = native.text(native.codec);
    info.title = native.text(native.title);
    info.artist = native.text(native.artist);
    info.album = native.text(native.album);
    info.album_artist = native.text(native.album_artist);
    info.disc = native.text(native.disc);
    info.track = native.text(native.track);
    info.date = native.text(native.date);
    ensure!(
      native.audio_status != AVERROR_DECODER_NOT_FOUND,
      "no decoder is installed for its {} audio",
      info.codec.as_deref().unwrap_or("unknown")
    );
    ensure!(native.audio_status >= 0, "it has no audio track");
    Ok(())
  })();
  info.error = result
    .err()
    .map(|error| file_problem(path).unwrap_or_else(|| error.to_string()));
  info
}

/// Explains why a file cannot be played, using the player's own error as a last resort.
pub fn diagnose(path: &Path, fallback: &str) -> String {
  file_problem(path)
    .or_else(|| inspect(path).error)
    .unwrap_or_else(|| fallback.to_owned())
}

/// Finds problems that are visible without decoding the file.
fn file_problem(path: &Path) -> Option<String> {
  let describe = |error: io::Error| match error.kind() {
    io::ErrorKind::NotFound if path.parent().is_some_and(|parent| !parent.exists()) => {
      "its folder is missing (moved, or the drive is not mounted)".to_owned()
    }
    io::ErrorKind::NotFound => "the file was moved or deleted".to_owned(),
    io::ErrorKind::PermissionDenied => "you do not have permission to read it".to_owned(),
    _ => format!("it cannot be read: {error}"),
  };
  let metadata = match fs::metadata(path) {
    Ok(metadata) => metadata,
    Err(error) => return Some(describe(error)),
  };
  if !metadata.is_file() {
    return Some("the path is not a regular file".to_owned());
  }
  if metadata.len() == 0 {
    return Some("the file is empty (0 bytes)".to_owned());
  }
  let mut head = Vec::new();
  if let Err(error) = fs::File::open(path).and_then(|file| file.take(4096).read_to_end(&mut head)) {
    return Some(describe(error));
  }
  if head.iter().all(|byte| *byte == 0) {
    return Some("it starts with blank data (incomplete download or copy)".to_owned());
  }
  let text = String::from_utf8_lossy(&head).trim_start().to_lowercase();
  (text.starts_with("<!doctype html") || text.starts_with("<html"))
    .then(|| "it is a web page saved with an audio name".to_owned())
}

fn libav_error(code: c_int) -> String {
  if code == AVERROR_INVALIDDATA {
    return "its contents are damaged or not a known audio format".to_owned();
  }
  let mut text = [0 as c_char; 128];
  // SAFETY: The buffer is writable for its full size and av_strerror always terminates it.
  unsafe {
    music_media_error(code, text.as_mut_ptr(), text.len());
    CStr::from_ptr(text.as_ptr())
  }
  .to_string_lossy()
  .into_owned()
}

/// Reads the tags the library uses. Unreadable files return no tags.
pub fn read_track(path: &Path) -> Track {
  let info = inspect(path);
  let number = |text: Option<String>| {
    text
      .as_deref()
      .and_then(|text| text.split('/').next())
      .and_then(|text| text.trim().parse().ok())
  };
  let text = |text: Option<String>| text.filter(|text| !text.trim().is_empty());
  Track {
    path: path.to_owned(),
    title: text(info.title),
    artist: text(info.artist),
    album: text(info.album),
    album_artist: text(info.album_artist),
    disc: number(info.disc),
    track: number(info.track),
    date: text(info.date),
    duration: info.duration,
  }
}

const fn error_tag(tag: [u8; 4]) -> c_int {
  -c_int::from_le_bytes(tag)
}

// These mirror FFERRTAG in libavutil/error.h.
const AVERROR_INVALIDDATA: c_int = error_tag(*b"INDA");
const AVERROR_DECODER_NOT_FOUND: c_int = error_tag([0xF8, b'D', b'E', b'C']);

#[derive(Default)]
#[repr(C)]
struct NativeMedia {
  title: *mut c_char,
  artist: *mut c_char,
  album: *mut c_char,
  album_artist: *mut c_char,
  disc: *mut c_char,
  track: *mut c_char,
  date: *mut c_char,
  cover: *mut u8,
  cover_size: usize,
  format: *const c_char,
  codec: *const c_char,
  duration_us: i64,
  sample_rate: c_int,
  channels: c_int,
  audio_status: c_int,
}

unsafe extern "C" {
  fn music_media_read(
    path: *const c_char,
    media: *mut NativeMedia,
    bins: *mut [i16; 2],
    count: usize,
  ) -> c_int;
  fn music_media_free(media: *mut NativeMedia);
  fn music_media_error(error: c_int, text: *mut c_char, size: usize);
}

impl NativeMedia {
  fn text(&self, text: *const c_char) -> Option<String> {
    if text.is_null() {
      return None;
    }
    // SAFETY: Callers pass a tag owned by self or a static libav format/codec name.
    Some(
      unsafe { CStr::from_ptr(text) }
        .to_string_lossy()
        .into_owned(),
    )
  }

  fn cover(&self) -> Option<&[u8]> {
    if self.cover.is_null() || self.cover_size == 0 {
      return None;
    }
    // SAFETY: The native bridge allocated cover_size bytes, valid until self is dropped.
    Some(unsafe { slice::from_raw_parts(self.cover, self.cover_size) })
  }
}

impl Drop for NativeMedia {
  fn drop(&mut self) {
    // SAFETY: The bridge releases each pointer with the allocator that created it.
    unsafe { music_media_free(self) }
  }
}

fn analyze(path: &Path, cache: &Path) -> Result<Media> {
  let info = path.metadata()?;
  let mut hash = DefaultHasher::new();
  (path, info.len(), info.modified().ok(), 2_u8).hash(&mut hash);
  let base = cache.join(format!("{:016x}", hash.finish()));
  let saved = base.with_extension("json");
  if let Ok(data) = fs::read(&saved)
    && let Ok(mut media) = serde_json::from_slice::<Media>(&data)
  {
    if media.cover.as_ref().is_none_or(|cover| !cover.is_file()) {
      media.cover = adjacent_cover(path);
    }
    return Ok(media);
  }

  let filename = CString::new(path.as_os_str().as_encoded_bytes())?;
  let mut native = NativeMedia::default();
  let mut waveform = vec![[0, 0]; BINS];
  // SAFETY: All arguments live through the call and waveform has BINS writable pairs.
  let bins = unsafe {
    music_media_read(
      filename.as_ptr(),
      &mut native,
      waveform.as_mut_ptr(),
      waveform.len(),
    )
  };
  ensure!(bins >= 0, "libav could not inspect {}", path.display());
  waveform.truncate(bins as usize);
  let embedded = native.cover().and_then(|data| {
    let extension = match image::guess_format(data).ok()? {
      image::ImageFormat::Jpeg => "jpg",
      image::ImageFormat::Png => "png",
      image::ImageFormat::WebP => "webp",
      image::ImageFormat::Gif => "gif",
      image::ImageFormat::Bmp => "bmp",
      _ => return None,
    };
    let destination = base.with_extension(extension);
    write_atomic(&destination, data).ok()?;
    Some(destination)
  });
  let mut media = Media {
    title: native.text(native.title),
    artist: native.text(native.artist),
    album: native.text(native.album),
    cover: embedded,
    waveform,
  };
  write_atomic(&saved, &serde_json::to_vec(&media)?)?;
  if media.cover.is_none() {
    media.cover = adjacent_cover(path);
  }
  Ok(media)
}

/// Finds artwork named after the track, or with a common cover name in any letter case.
fn adjacent_cover(path: &Path) -> Option<PathBuf> {
  let track = path.file_stem()?.to_str()?.to_lowercase();
  let priority = |candidate: &Path| {
    let stem = candidate.file_stem()?.to_str()?.to_lowercase();
    let extension = candidate.extension()?.to_str()?.to_lowercase();
    let extension = COVER_EXTENSIONS
      .iter()
      .position(|known| *known == extension)?;
    let name = if stem == track {
      0
    } else {
      1 + COVER_NAMES.iter().position(|known| *known == stem)?
    };
    Some((name, extension))
  };
  fs::read_dir(path.parent()?)
    .ok()?
    .filter_map(|entry| {
      let candidate = entry.ok()?.path();
      let priority = priority(&candidate)?;
      candidate.is_file().then_some((priority, candidate))
    })
    .min()
    .map(|(_, candidate)| candidate)
}

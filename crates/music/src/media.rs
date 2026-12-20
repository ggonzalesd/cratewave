use std::{
  collections::hash_map::DefaultHasher,
  ffi::{CStr, CString, c_char, c_int},
  fs,
  hash::{Hash, Hasher},
  path::{Path, PathBuf},
  ptr, slice,
  sync::mpsc::{self, Receiver, Sender},
  thread,
};

use anyhow::{Result, ensure};
use player_protocol::Media;

use crate::paths::write_atomic;

const BINS: usize = 512;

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
    ensure!(status >= 0, "Could not read media metadata");
    info.duration = (native.duration_us > 0).then_some(native.duration_us as f64 / 1_000_000.0);
    info.sample_rate = (native.sample_rate > 0).then_some(native.sample_rate);
    info.channels = (native.channels > 0).then_some(native.channels);
    info.format = native.text(native.format);
    info.codec = native.text(native.codec);
    info.title = native.text(native.title);
    info.artist = native.text(native.artist);
    info.album = native.text(native.album);
    Ok(())
  })();
  info.error = result.err().map(|error| error.to_string());
  info
}

#[derive(Default)]
#[repr(C)]
struct NativeMedia {
  title: *mut c_char,
  artist: *mut c_char,
  album: *mut c_char,
  cover: *mut u8,
  cover_size: usize,
  format: *const c_char,
  codec: *const c_char,
  duration_us: i64,
  sample_rate: c_int,
  channels: c_int,
}

unsafe extern "C" {
  fn music_media_read(
    path: *const c_char,
    media: *mut NativeMedia,
    bins: *mut [i16; 2],
    count: usize,
  ) -> c_int;
  fn music_media_free(media: *mut NativeMedia);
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

fn adjacent_cover(path: &Path) -> Option<PathBuf> {
  let directory = path.parent()?;
  [
    "cover.jpg",
    "cover.png",
    "folder.jpg",
    "folder.png",
    "cover.webp",
  ]
  .into_iter()
  .map(|name| directory.join(name))
  .find(|path| path.is_file())
}

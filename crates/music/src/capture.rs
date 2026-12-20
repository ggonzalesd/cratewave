use std::{
  ffi::{CString, c_char, c_int, c_void},
  ptr::NonNull,
  sync::{Arc, Mutex, Once, Weak},
  thread,
  time::{Duration, Instant},
};

use crate::{
  engine::audio_node_name,
  spectrum_analysis::{Analyzer, Bands, SAMPLE_RATE, WINDOW},
};

const HOP: usize = SAMPLE_RATE as usize / 30;
const FRESHNESS: Duration = Duration::from_millis(170);

unsafe extern "C" {
  fn music_capture_init();
  fn music_capture_open(node: *const c_char, rate: u32, size: usize) -> *mut c_void;
  fn music_capture_poll(capture: *mut c_void, stereo: *mut [f32; 2], hop: usize) -> c_int;
  fn music_capture_close(capture: *mut c_void);
}

struct Stream(NonNull<c_void>);

impl Stream {
  fn open(pid: u32) -> Option<Self> {
    static INIT: Once = Once::new();
    // SAFETY: This initializes PipeWire for the process without sharing an event loop.
    INIT.call_once(|| unsafe { music_capture_init() });
    let node = CString::new(audio_node_name(pid)).ok()?;
    // SAFETY: The native code copies the name before returning and owns the stream.
    NonNull::new(unsafe { music_capture_open(node.as_ptr(), SAMPLE_RATE, WINDOW) }).map(Self)
  }

  fn poll(&mut self, stereo: &mut [[f32; 2]; WINDOW]) -> Result<bool, ()> {
    // SAFETY: The stream stays on its creating thread and stereo holds exactly WINDOW frames.
    match unsafe { music_capture_poll(self.0.as_ptr(), stereo.as_mut_ptr(), HOP) } {
      1 => Ok(true),
      0 => Ok(false),
      _ => Err(()),
    }
  }
}

impl Drop for Stream {
  fn drop(&mut self) {
    // SAFETY: The calling thread owns this handle and closes it exactly once.
    unsafe { music_capture_close(self.0.as_ptr()) }
  }
}

type Latest = Mutex<Option<(Instant, Bands)>>;

pub struct Capture(Arc<Latest>);

impl Capture {
  pub fn start(pid: u32) -> Option<Self> {
    let latest = Arc::new(Mutex::new(None));
    let reader = Arc::downgrade(&latest);
    thread::Builder::new()
      .name("music-spectrum".to_owned())
      .spawn(move || capture(pid, &reader))
      .ok()?;
    Some(Self(latest))
  }

  pub fn bands(&self) -> Option<Bands> {
    self
      .0
      .try_lock()
      .ok()?
      .filter(|(received, _)| received.elapsed() < FRESHNESS)
      .map(|(_, bands)| bands)
  }
}

fn capture(pid: u32, output: &Weak<Latest>) {
  let mut stereo = Box::new([[0.0; 2]; WINDOW]);
  let mut analyzer = Analyzer::new();
  while output.strong_count() != 0 {
    if let Some(mut stream) = Stream::open(pid) {
      while output.strong_count() != 0 {
        match stream.poll(&mut stereo) {
          Ok(false) => {}
          Ok(true) => {
            if let Some(latest) = output.upgrade() {
              let bands = analyzer.analyze(&stereo);
              if let Ok(mut latest) = latest.lock() {
                *latest = Some((Instant::now(), bands));
              }
            }
          }
          Err(()) => break,
        }
      }
    }
    if output.strong_count() != 0 {
      thread::sleep(Duration::from_millis(500));
    }
  }
}

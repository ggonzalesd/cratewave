use std::{
  env,
  ffi::{CStr, CString, c_char, c_double, c_int, c_void},
  ptr::{self, NonNull},
};

use anyhow::{Context, Result, bail, ensure};
use player_core::{EQ_FREQUENCIES, EQ_MAX_GAIN, Equalizer, Filter};

unsafe extern "C" {
  fn mpv_create() -> *mut c_void;
  fn mpv_initialize(handle: *mut c_void) -> c_int;
  fn mpv_terminate_destroy(handle: *mut c_void);
  fn mpv_set_option_string(handle: *mut c_void, name: *const c_char, value: *const c_char)
  -> c_int;
  fn mpv_set_property_string(
    handle: *mut c_void,
    name: *const c_char,
    value: *const c_char,
  ) -> c_int;
  fn mpv_command(handle: *mut c_void, args: *const *const c_char) -> c_int;
  fn mpv_error_string(error: c_int) -> *const c_char;
  fn music_mpv_observe(handle: *mut c_void) -> c_int;
  fn music_mpv_open(handle: *mut c_void, path: *const c_char, entry: *mut i64) -> c_int;
  fn music_mpv_event(
    handle: *mut c_void,
    value: *mut c_double,
    error: *mut c_int,
    entry: *mut i64,
  ) -> c_int;
}

pub enum Event {
  Start(i64),
  Loaded,
  Finished(i64),
  Failed(i64, Failure),
  Position(f64),
  Duration(f64),
  Shutdown,
}

pub struct Failure {
  pub message: String,
  /// Another file could still play. False for problems such as a missing audio device.
  pub file: bool,
}

impl Failure {
  fn new(error: c_int) -> Self {
    // MPV_ERROR_LOADING_FAILED, NOTHING_TO_PLAY, UNKNOWN_FORMAT and UNSUPPORTED.
    let file = matches!(error, -13 | -16 | -17 | -18);
    Self {
      message: error_message(error),
      file,
    }
  }
}

pub struct Engine(NonNull<c_void>);

pub(crate) fn audio_node_name(pid: u32) -> String {
  format!("music-player-{pid}")
}

impl Engine {
  pub fn start() -> Result<Self> {
    let output = env::var_os("MUSIC_AUDIO_OUTPUT")
      .map(|output| CString::new(output.into_encoded_bytes()))
      .transpose()?;
    Self::with_audio_output(output.as_deref())
  }

  pub(crate) fn with_audio_output(output: Option<&CStr>) -> Result<Self> {
    // SAFETY: mpv_create takes no arguments. A non-null result is owned by Engine.
    let engine = Self(NonNull::new(unsafe { mpv_create() }).context("cannot create libmpv")?);
    for (name, value) in [
      (c"config", c"no"),
      (c"idle", c"yes"),
      (c"terminal", c"no"),
      (c"vid", c"no"),
      (c"audio-display", c"no"),
      (c"load-scripts", c"no"),
    ] {
      engine.option(name, value)?;
    }
    if let Some(output) = output {
      engine.option(c"ao", output)?;
    }
    let client = CString::new(audio_node_name(std::process::id()))?;
    engine.option(c"audio-client-name", &client)?;
    // SAFETY: The handle is alive and initialized exactly once, before observing properties.
    check(unsafe { mpv_initialize(engine.0.as_ptr()) })?;
    // SAFETY: The initialized handle stays valid through registration.
    check(unsafe { music_mpv_observe(engine.0.as_ptr()) })?;
    Ok(engine)
  }

  fn option(&self, name: &CStr, value: &CStr) -> Result<()> {
    // SAFETY: The handle and both NUL-terminated strings are valid through the call.
    check(unsafe { mpv_set_option_string(self.0.as_ptr(), name.as_ptr(), value.as_ptr()) })
  }

  pub fn property(&mut self, name: &CStr, value: &str) -> Result<()> {
    let value = CString::new(value)?;
    // SAFETY: The initialized handle and strings remain valid for this synchronous call.
    check(unsafe { mpv_set_property_string(self.0.as_ptr(), name.as_ptr(), value.as_ptr()) })
  }

  pub fn open(&mut self, path: &str) -> Result<i64> {
    let path = CString::new(path)?;
    let mut entry = 0;
    // SAFETY: The initialized handle, string and output reference are valid for this call.
    check(unsafe { music_mpv_open(self.0.as_ptr(), path.as_ptr(), &mut entry) })?;
    Ok(entry)
  }

  pub fn command(&mut self, arguments: &[&str]) -> Result<()> {
    let strings = arguments
      .iter()
      .map(|argument| CString::new(*argument))
      .collect::<std::result::Result<Vec<_>, _>>()?;
    let pointers: Vec<_> = strings
      .iter()
      .map(|argument| argument.as_ptr())
      .chain(std::iter::once(ptr::null()))
      .collect();
    // SAFETY: The array is null-terminated, and it and every string live through mpv_command.
    check(unsafe { mpv_command(self.0.as_ptr(), pointers.as_ptr()) })
  }

  pub fn poll(&mut self) -> Option<Event> {
    loop {
      let (mut value, mut error, mut entry) = (0.0, 0, 0);
      // SAFETY: The handle and output references are valid. The bridge copies event data.
      match unsafe { music_mpv_event(self.0.as_ptr(), &mut value, &mut error, &mut entry) } {
        0 => return None,
        1 => return Some(Event::Start(entry)),
        2 => return Some(Event::Loaded),
        3 => return Some(Event::Finished(entry)),
        4 => return Some(Event::Failed(entry, Failure::new(error))),
        5 => return Some(Event::Position(value)),
        6 => return Some(Event::Duration(value)),
        7 => return Some(Event::Shutdown),
        _ => {}
      }
    }
  }

  pub fn set_filter(&mut self, preset: Filter) -> Result<()> {
    let chain = match preset {
      Filter::Off => "",
      Filter::Bass => "lavfi=[bass=g=5:f=100,alimiter=limit=0.95:level=0]",
      Filter::Voice => {
        "lavfi=[highpass=f=90,equalizer=f=2500:t=q:w=1:g=4,alimiter=limit=0.95:level=0]"
      }
    };
    self.property(c"af", chain)
  }

  pub fn set_equalizer(&mut self, gains: Equalizer) -> Result<()> {
    ensure!(
      gains
        .iter()
        .all(|gain| (-EQ_MAX_GAIN..=EQ_MAX_GAIN).contains(gain)),
      "EQ gains must be between -{EQ_MAX_GAIN} and {EQ_MAX_GAIN} dB"
    );
    let mut bands = EQ_FREQUENCIES
      .into_iter()
      .zip(gains)
      .filter(|&(_, gain)| gain != 0)
      .map(|(frequency, gain)| format!("equalizer=f={frequency}:t=o:w=2:g={gain}"))
      .peekable();
    if bands.peek().is_none() {
      return self.set_filter(Filter::Off);
    }
    let chain = bands
      .chain(std::iter::once("alimiter=limit=0.95:level=0".to_owned()))
      .collect::<Vec<_>>()
      .join(",");
    self.property(c"af", &format!("lavfi=[{chain}]"))
  }
}

impl Drop for Engine {
  fn drop(&mut self) {
    // SAFETY: Engine owns the only Rust handle, which is destroyed exactly once.
    unsafe { mpv_terminate_destroy(self.0.as_ptr()) };
  }
}

fn check(result: c_int) -> Result<()> {
  if result < 0 {
    bail!("libmpv: {}", error_message(result));
  }
  Ok(())
}

fn error_message(error: c_int) -> String {
  // SAFETY: libmpv returns a static NUL-terminated string for every error code.
  unsafe { CStr::from_ptr(mpv_error_string(error)) }
    .to_string_lossy()
    .into_owned()
}

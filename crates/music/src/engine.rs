use std::{
  env,
  ffi::{CStr, CString, c_char, c_double, c_int, c_void},
  ptr::{self, NonNull},
};

use anyhow::{Context, Result, bail, ensure};
use player_core::{EQ_FREQUENCIES, EQ_MAX_GAIN, Effects, Equalizer, Filter, Space};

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

  pub fn set_sound(
    &mut self,
    filter: Filter,
    equalizer: Option<Equalizer>,
    effects: Effects,
  ) -> Result<()> {
    let chain = sound_chain(filter, equalizer, effects)?;
    if chain.is_empty() {
      return self.property(c"af", "");
    }
    // The length prefix lets the graph contain any character that mpv would parse.
    self.property(c"af", &format!("lavfi=%{}%{chain}", chain.len()))
  }
}

/// Builds the libavfilter graph for the equalizer and effects, ending in one limiter.
pub(crate) fn sound_chain(
  filter: Filter,
  equalizer: Option<Equalizer>,
  effects: Effects,
) -> Result<String> {
  ensure!(
    effects.valid(),
    "effect levels go up to 100%, feedback up to {}% and echo delay from {} to {} ms",
    Effects::MAX_FEEDBACK,
    Effects::DELAY.start(),
    Effects::DELAY.end()
  );
  let mut stages = Vec::new();
  if let Some(gains) = equalizer {
    ensure!(
      gains
        .iter()
        .all(|gain| (-EQ_MAX_GAIN..=EQ_MAX_GAIN).contains(gain)),
      "EQ gains must be between -{EQ_MAX_GAIN} and {EQ_MAX_GAIN} dB"
    );
    stages.extend(
      EQ_FREQUENCIES
        .into_iter()
        .zip(gains)
        .filter(|&(_, gain)| gain != 0)
        .map(|(frequency, gain)| format!("equalizer=f={frequency}:t=o:w=2:g={gain}")),
    );
  } else {
    match filter {
      Filter::Off => {}
      Filter::Bass => stages.push("bass=g=5:f=100".to_owned()),
      Filter::Voice => {
        stages.push("highpass=f=90,equalizer=f=2500:t=q:w=1:g=4".to_owned());
      }
    }
  }
  let mut power = 1.0;
  if effects.echo > 0 {
    let levels = echo_levels(effects);
    power *= 1.0 + levels.iter().map(|level| level * level).sum::<f64>();
    let join = |values: Vec<String>| values.join("|");
    stages.push(format!(
      "aecho=1:1:{}:{}",
      join(
        (1..=levels.len())
          .map(|echo| (echo * usize::from(effects.delay)).to_string())
          .collect()
      ),
      join(levels.iter().map(|level| format!("{level:.4}")).collect()),
    ));
  }
  if effects.reverb > 0 {
    let level = f64::from(effects.reverb) / 100.0;
    power *= 1.0 + level * level;
    stages.push(reverb(effects.space, level));
  }
  if stages.is_empty() {
    return Ok(String::new());
  }
  if effects.active() {
    // Compensate the added energy so effects do not push loud music into the limiter.
    stages.push(format!("volume={:.4}", power.sqrt().recip()));
  }
  stages.push("alimiter=limit=0.95:level=0".to_owned());
  Ok(stages.join(","))
}

fn echo_levels(effects: Effects) -> Vec<f64> {
  const LIMIT: usize = 16;
  const INAUDIBLE: f64 = 0.01;
  let feedback = f64::from(effects.feedback) / 100.0;
  std::iter::successors(Some(f64::from(effects.echo) / 100.0), |level| {
    Some(level * feedback).filter(|level| *level >= INAUDIBLE)
  })
  .take(LIMIT)
  .collect()
}

/// Convolves the music with decaying stereo noise, which behaves like the echoes of a real space.
fn reverb(space: Space, level: f64) -> String {
  let (seconds, delay) = match space {
    Space::Room => (0.5, 8),
    Space::Hall => (1.8, 20),
    Space::Cathedral => (4.5, 35),
  };
  // The level falls 60 dB over the duration. A second seed makes the channels independent.
  let decay = format!("(random(0)*2-1)*exp(-6.9*t/{seconds})");
  let impulse = format!(
    "aevalsrc='{decay}|if(eq(n,0),st(0,7919)*0,0)+{decay}':d={seconds}:s=48000,\
     highpass=f=150,lowpass=f=6000,adelay={delay}:all=1"
  );
  format!(
    "aresample=48000,aformat=channel_layouts=stereo,asplit[dry][send];{impulse}[impulse];\
     [send][impulse]afir=irnorm=2[wet];\
     [dry][wet]amix=inputs=2:normalize=0:weights='1 {level}':duration=first"
  )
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

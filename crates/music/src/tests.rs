use std::{
  fs,
  path::Path,
  thread,
  time::{Duration, Instant},
};

use anyhow::{Result, ensure};
use player_core::{Effects, Filter, Space};

use crate::{
  engine::{Engine, Event, sound_chain},
  media::{Analyzer, inspect},
};

fn test_wave(path: &Path) -> Result<()> {
  let pcm: Vec<_> = (0..8_000)
    .flat_map(|index| {
      let sample = if index % 20 < 10 { 2500_i16 } else { -2500_i16 };
      sample.to_le_bytes()
    })
    .collect();
  let length = pcm.len() as u32;
  let mut wav = b"RIFF".to_vec();
  wav.extend_from_slice(&(36 + length).to_le_bytes());
  wav.extend_from_slice(b"WAVEfmt ");
  wav.extend_from_slice(&16_u32.to_le_bytes());
  wav.extend_from_slice(&1_u16.to_le_bytes());
  wav.extend_from_slice(&1_u16.to_le_bytes());
  wav.extend_from_slice(&8_000_u32.to_le_bytes());
  wav.extend_from_slice(&16_000_u32.to_le_bytes());
  wav.extend_from_slice(&2_u16.to_le_bytes());
  wav.extend_from_slice(&16_u16.to_le_bytes());
  wav.extend_from_slice(b"data");
  wav.extend_from_slice(&length.to_le_bytes());
  wav.extend_from_slice(&pcm);
  fs::write(path, wav)?;
  Ok(())
}

#[test]
fn libav_extracts_peaks_and_finds_local_artwork() -> Result<()> {
  let dir = tempfile::tempdir()?;
  let path = dir.path().join("tone.wav");
  let cover = dir.path().join("cover.png");
  test_wave(&path)?;
  image::RgbImage::new(2, 2).save(&cover)?;
  let info = inspect(&path);
  assert!(info.error.is_none(), "{:?}", info.error);
  assert_eq!(info.size, Some(fs::metadata(&path)?.len()));
  assert_eq!(info.duration, Some(1.0));
  assert_eq!(info.format.as_deref(), Some("wav"));
  assert_eq!(info.codec.as_deref(), Some("pcm_s16le"));
  assert_eq!(info.sample_rate, Some(8000));
  assert_eq!(info.channels, Some(1));
  let analyzer = Analyzer::start(dir.path().to_path_buf());
  analyzer.request(12, path.clone());
  let (serial, media) = analyzer.results.recv_timeout(Duration::from_secs(4))?;
  assert_eq!(serial, 12);
  assert_eq!(media.cover, Some(cover));
  assert!(media.waveform.len() > 400);
  assert!(
    media
      .waveform
      .iter()
      .any(|[min, max]| *min < -2000 && *max > 2000)
  );
  analyzer.request(13, path);
  assert_eq!(
    analyzer.results.recv_timeout(Duration::from_secs(4))?,
    (13, media)
  );
  Ok(())
}

#[test]
fn libmpv_decodes_audio_and_applies_presets() -> Result<()> {
  let dir = tempfile::tempdir()?;
  let path = dir.path().join("tone.wav");
  test_wave(&path)?;
  let mut engine = Engine::with_audio_output(Some(c"null"))?;
  engine.property(c"pause", "yes")?;
  engine.open(path.to_str().expect("UTF-8 test path"))?;
  let started = Instant::now();
  let mut loaded = false;
  let mut duration = None;
  while !loaded || duration.is_none() {
    match engine.poll() {
      Some(Event::Loaded) => loaded = true,
      Some(Event::Duration(value)) => duration = Some(value),
      Some(Event::Failed(_, error)) => anyhow::bail!("{}", error.message),
      None => thread::sleep(Duration::from_millis(10)),
      _ => {}
    }
    ensure!(
      started.elapsed() < Duration::from_secs(4),
      "libmpv did not decode the test track"
    );
  }
  assert!((duration.unwrap_or(0.0) - 1.0).abs() < 0.05);
  let off = Effects::default();
  let full = Effects {
    reverb: 100,
    echo: 100,
    feedback: Effects::MAX_FEEDBACK,
    ..off
  };
  engine.set_sound(Filter::Bass, None, off)?;
  engine.set_sound(Filter::Voice, None, full)?;
  engine.set_sound(Filter::Off, Some([4, -3, 2, 0, 0]), off)?;
  let invalid = engine.set_sound(Filter::Off, Some([13, 0, 0, 0, 0]), off);
  assert!(invalid.is_err());
  let invalid = engine.set_sound(Filter::Off, None, Effects { delay: 0, ..full });
  assert!(invalid.is_err());
  engine.set_sound(Filter::Off, None, off)?;
  Ok(())
}

#[test]
fn queue_and_position_survive_player_restart() -> Result<()> {
  use player_protocol::{Command, Playback, Snapshot};

  fn wait_for(
    player: &mut crate::player::Player,
    matches: impl Fn(&Snapshot) -> bool,
  ) -> Result<Snapshot> {
    let start = Instant::now();
    loop {
      player.tick()?;
      let state = player.snapshot();
      if matches(&state) {
        return Ok(state);
      }
      ensure!(
        start.elapsed() < Duration::from_secs(4),
        "unexpected playback state: {:?}",
        state
      );
      thread::sleep(Duration::from_millis(10));
    }
  }

  let base = tempfile::tempdir()?;
  let first = base.path().join("first.wav");
  let second = base.path().join("second.wav");
  test_wave(&first)?;
  test_wave(&second)?;
  let state_file = base.path().join("state.json");
  let new_player = || {
    crate::player::Player::with_engine(
      state_file.clone(),
      base.path().to_path_buf(),
      Engine::with_audio_output(Some(c"null"))?,
    )
  };
  let mut player = new_player()?;
  player.handle(Command::Enqueue {
    paths: vec![first, second],
    play: true,
  })?;
  player.handle(Command::Pause)?;
  wait_for(&mut player, |state| state.duration.is_some())?;
  player.handle(Command::Save {
    name: "test".to_owned(),
  })?;
  player.handle(Command::Equalizer {
    gains: [4, -3, 2, 0, 0],
  })?;
  let effects = Effects {
    reverb: 30,
    space: Space::Cathedral,
    ..Effects::default()
  };
  player.handle(Command::Effects { effects })?;
  player.handle(Command::Seek { seconds: 0.55 })?;
  wait_for(&mut player, |state| state.position >= 0.5)?;
  drop(player);

  let mut restored = new_player()?;
  let state = wait_for(&mut restored, |state| {
    state.duration.is_some() && state.position >= 0.5
  })?;
  assert_eq!(state.playback, Playback::Paused);
  assert_eq!(state.tracks.len(), 2);
  assert_eq!(state.playlists["test"], 2);
  assert_eq!(state.active_playlist.as_deref(), Some("test"));
  assert_eq!(state.equalizer, Some([4, -3, 2, 0, 0]));
  assert_eq!(state.effects, effects);
  restored.handle(Command::Next)?;
  let state = wait_for(&mut restored, |state| {
    state.duration.is_some() && state.current == Some(1)
  })?;
  assert_eq!(state.playback, Playback::Playing);
  Ok(())
}

#[test]
fn editing_an_open_playlist_persists_without_saving_again() -> Result<()> {
  use player_protocol::{Command, Response};
  use std::os::unix::fs::symlink;

  let directory = tempfile::tempdir()?;
  let first = directory.path().join("first.wav");
  let second = directory.path().join("second.wav");
  let third = directory.path().join("third.wav");
  for path in [&first, &second, &third] {
    test_wave(path)?;
  }
  let alias = directory.path().join("alias.wav");
  symlink(&first, &alias)?;
  let create_player = || {
    crate::player::Player::with_engine(
      directory.path().join("state.json"),
      directory.path().to_path_buf(),
      Engine::with_audio_output(Some(c"null"))?,
    )
  };
  let mut player = create_player()?;
  for name in ["editing", "other"] {
    player.handle(Command::ImportPlaylist {
      name: name.to_owned(),
      paths: vec![first.clone(), alias.clone(), second.clone()],
    })?;
  }
  player.handle(Command::Enqueue {
    paths: vec![third.clone()],
    play: false,
  })?;
  assert_eq!(player.snapshot().playlists["editing"], 2);
  assert_eq!(player.snapshot().playlists["other"], 2);
  let load = || Command::Load {
    name: "editing".to_owned(),
  };
  player.handle(load())?;
  let response = player.handle(Command::Enqueue {
    paths: vec![alias, third.clone(), third.clone()],
    play: true,
  })?;
  let Response::Ok {
    enqueue: Some(stats),
  } = response
  else {
    anyhow::bail!("enqueue did not return its counts");
  };
  assert_eq!((stats.added, stats.duplicates), (1, 2));
  assert_eq!(player.snapshot().current, Some(0));
  assert_eq!(player.snapshot().playlists["editing"], 3);
  let response = player.handle(Command::Enqueue {
    paths: vec![third.clone()],
    play: false,
  })?;
  let Response::Ok {
    enqueue: Some(stats),
  } = response
  else {
    anyhow::bail!("enqueue did not return its counts");
  };
  assert_eq!((stats.added, stats.duplicates), (0, 1));
  assert_eq!(player.snapshot().playlists["other"], 2);
  player.handle(load())?;
  assert_eq!(
    player.snapshot().tracks,
    [first.clone(), second, third.clone()]
  );
  player.handle(Command::Move { from: 2, to: 1 })?;
  player.handle(Command::Remove { index: 2 })?;
  drop(player);

  let mut player = create_player()?;
  player.handle(load())?;
  assert_eq!(player.snapshot().tracks, [first, third]);
  assert_eq!(player.snapshot().playlists["other"], 2);
  Ok(())
}

#[test]
fn copying_and_rating_tracks_preserves_playlist_membership_and_audio_files() -> Result<()> {
  use player_protocol::Command;

  let dir = tempfile::tempdir()?;
  let track = dir.path().join("track.wav");
  let other = dir.path().join("other.wav");
  for path in [&track, &other] {
    test_wave(path)?;
  }
  let start = || {
    crate::player::Player::with_engine(
      dir.path().join("session.json"),
      dir.path().to_owned(),
      Engine::with_audio_output(Some(c"null"))?,
    )
  };
  let mut player = start()?;
  for (name, path) in [("source", &track), ("target", &other)] {
    player.handle(Command::ImportPlaylist {
      name: name.to_owned(),
      paths: vec![path.clone()],
    })?;
  }
  player.handle(Command::Load {
    name: "source".to_owned(),
  })?;
  let before = player.snapshot();
  let copy = || Command::CopyToPlaylist {
    path: track.clone(),
    name: "target".to_owned(),
  };
  player.handle(copy())?;
  assert!(player.handle(copy()).is_err());
  player.handle(Command::SetRating {
    path: track.clone(),
    rating: Some(4),
  })?;
  let after = player.snapshot();
  assert_eq!(before.tracks, after.tracks);
  assert_eq!(before.playback, after.playback);
  assert_eq!(before.track_serial, after.track_serial);
  assert_eq!(after.playlists["target"], 2);
  drop(player);

  let mut player = start()?;
  player.handle(Command::Load {
    name: "target".to_owned(),
  })?;
  let snapshot = player.snapshot();
  assert_eq!(snapshot.tracks, [other, track.clone()]);
  assert_eq!(snapshot.ratings.get(&track), Some(&4));
  player.handle(Command::SetRating {
    path: track.clone(),
    rating: None,
  })?;
  assert!(!player.snapshot().ratings.contains_key(&track));
  player.handle(Command::Remove { index: 1 })?;
  player.handle(Command::Delete {
    name: "source".to_owned(),
  })?;
  assert!(track.is_file());
  Ok(())
}

#[test]
fn mp3_opus_and_avi_play_through_the_native_backend() -> Result<()> {
  use std::process::Command;

  let directory = tempfile::tempdir()?;
  let source = directory.path().join("tone.wav");
  test_wave(&source)?;
  let analyzer = Analyzer::start(directory.path().to_path_buf());

  for (index, (extension, codec)) in [
    ("mp3", "libmp3lame"),
    ("opus", "libopus"),
    ("avi", "pcm_s16le"),
  ]
  .into_iter()
  .enumerate()
  {
    let path = directory.path().join(format!("tone.{extension}"));
    let mut ffmpeg = Command::new("ffmpeg");
    ffmpeg.args(["-nostdin", "-v", "error", "-i"]).arg(&source);
    if extension == "avi" {
      ffmpeg.args([
        "-f",
        "lavfi",
        "-i",
        "color=size=32x32:duration=1",
        "-map",
        "1:v:0",
        "-map",
        "0:a:0",
        "-c:v",
        "mpeg4",
        "-threads:v",
        "1",
      ]);
    }
    let status = ffmpeg.args(["-c:a", codec]).arg(&path).status()?;
    assert!(status.success(), "failed to create {extension} fixture");
    analyzer.request(index as u64, path.clone());
    let (serial, media) = analyzer.results.recv_timeout(Duration::from_secs(4))?;
    assert_eq!(serial, index as u64);
    assert!(
      !media.waveform.is_empty(),
      "{extension} had no decoded audio samples"
    );

    let mut engine = Engine::with_audio_output(Some(c"null"))?;
    engine.property(c"pause", "yes")?;
    engine.open(path.to_str().expect("UTF-8 test path"))?;
    let started = Instant::now();
    loop {
      match engine.poll() {
        Some(Event::Loaded) => break,
        Some(Event::Failed(_, error)) => anyhow::bail!("{extension}: {}", error.message),
        None => thread::sleep(Duration::from_millis(10)),
        _ => {}
      }
      ensure!(
        started.elapsed() < Duration::from_secs(4),
        "{extension} did not load"
      );
    }
  }
  Ok(())
}

#[test]
fn enqueue_response_is_compatible_in_both_directions() -> Result<()> {
  use player_protocol::{EnqueueStats, Response};

  #[derive(serde::Deserialize)]
  #[serde(tag = "type", rename_all = "snake_case")]
  enum OldResponse {
    Ok,
  }

  let new_response = Response::Ok {
    enqueue: Some(EnqueueStats {
      added: 1,
      duplicates: 2,
    }),
  };
  let wire = serde_json::to_string(&new_response)?;
  assert!(matches!(
    serde_json::from_str::<OldResponse>(&wire)?,
    OldResponse::Ok
  ));
  assert!(matches!(
    serde_json::from_str::<Response>(r#"{"type":"ok"}"#)?,
    Response::Ok { enqueue: None }
  ));
  Ok(())
}

fn start_player(directory: &Path) -> Result<crate::player::Player> {
  crate::player::Player::with_engine(
    directory.join("session.json"),
    directory.join("cache"),
    Engine::with_audio_output(Some(c"null"))?,
  )
}

fn wait_until(
  player: &mut crate::player::Player,
  matches: impl Fn(&player_protocol::Snapshot) -> bool,
) -> Result<player_protocol::Snapshot> {
  let started = Instant::now();
  loop {
    player.tick()?;
    let state = player.snapshot();
    if matches(&state) {
      return Ok(state);
    }
    ensure!(
      started.elapsed() < Duration::from_secs(6),
      "unexpected playback state: {state:?}"
    );
    thread::sleep(Duration::from_millis(10));
  }
}

#[test]
fn broken_tracks_are_skipped_with_a_reason() -> Result<()> {
  use player_protocol::{Command, Playback};

  let directory = tempfile::tempdir()?;
  fs::create_dir(directory.path().join("cache"))?;
  let names = [
    "first.wav",
    "missing.wav",
    "damaged.wav",
    "empty.wav",
    "last.wav",
  ];
  let paths = names.map(|name| directory.path().join(name));
  for path in &paths {
    test_wave(path)?;
  }
  fs::write(&paths[2], [0x5A; 5000])?;
  fs::write(&paths[3], [])?;
  let mut player = start_player(directory.path())?;
  player.handle(Command::Enqueue {
    paths: paths.to_vec(),
    play: true,
  })?;
  fs::remove_file(&paths[1])?;

  // The first track ends by itself and playback reaches the last one.
  let state = wait_until(&mut player, |state| {
    state.current == Some(4) && state.duration.is_some()
  })?;
  assert_eq!(state.playback, Playback::Playing);
  assert_eq!(state.broken.len(), 3);
  assert!(state.broken[&paths[1]].contains("moved or deleted"));
  assert!(state.broken[&paths[2]].contains("damaged"));
  assert!(state.broken[&paths[3]].contains("empty"));
  assert!(
    state
      .error
      .is_some_and(|error| error.contains("3 files") && error.contains("empty.wav"))
  );

  // Going back passes over the same files.
  player.handle(Command::Previous)?;
  wait_until(&mut player, |state| {
    state.current == Some(0) && state.duration.is_some()
  })?;

  // A repaired file loses its mark once it plays.
  test_wave(&paths[2])?;
  player.handle(Command::Select { index: 2 })?;
  wait_until(&mut player, |state| !state.broken.contains_key(&paths[2]))?;
  Ok(())
}

#[test]
fn a_queue_of_broken_tracks_stops_even_when_repeating() -> Result<()> {
  use player_core::Repeat;
  use player_protocol::{Command, Playback};

  let directory = tempfile::tempdir()?;
  fs::create_dir(directory.path().join("cache"))?;
  let paths = ["a.wav", "b.wav", "c.wav"].map(|name| directory.path().join(name));
  for path in &paths {
    fs::write(path, [0x5A; 5000])?;
  }
  let mut player = start_player(directory.path())?;
  for mode in [Repeat::Queue, Repeat::Track] {
    player.handle(Command::Repeat { mode })?;
    player.handle(Command::Enqueue {
      paths: paths.to_vec(),
      play: true,
    })?;
    let state = wait_until(&mut player, |state| state.playback == Playback::Stopped)?;
    assert!(state.error.is_some());
    assert_eq!(state.broken.len(), 3);
  }
  Ok(())
}

#[test]
fn folders_include_uncommon_formats_links_and_any_cover_name() -> Result<()> {
  use std::os::unix::fs::symlink;

  let directory = tempfile::tempdir()?;
  let music = directory.path().join("music");
  let outside = directory.path().join("outside");
  fs::create_dir(&music)?;
  fs::create_dir(&outside)?;
  for name in ["a.tta", "b.CAF", "c.dsf", "notes.txt", "linked.wav"] {
    fs::write(music.join(name), b"x")?;
  }
  fs::write(music.join("video.ts"), [0x47, 0])?;
  fs::write(music.join("source.ts"), b"export {}")?;
  fs::write(outside.join("d.mp2"), b"x")?;
  symlink(&outside, music.join("more"))?;
  symlink(&music, outside.join("loop"))?;
  symlink("nowhere", music.join("dangling.mp3"))?;
  let files = crate::paths::media_files(vec![music.clone()], directory.path())?;
  let names: Vec<_> = files
    .iter()
    .filter_map(|path| path.file_name()?.to_str())
    .collect();
  assert_eq!(
    names,
    ["a.tta", "b.CAF", "c.dsf", "linked.wav", "d.mp2", "video.ts"]
  );

  let track = music.join("tone.wav");
  test_wave(&track)?;
  let cover = music.join("Front.JPEG");
  image::RgbImage::new(2, 2).save_with_format(&cover, image::ImageFormat::Png)?;
  let analyzer = Analyzer::start(directory.path().to_path_buf());
  analyzer.request(1, track);
  let (_, media) = analyzer.results.recv_timeout(Duration::from_secs(4))?;
  assert_eq!(media.cover, Some(cover));
  Ok(())
}

#[test]
fn library_reads_tags_once_and_forgets_removed_tracks() -> Result<()> {
  use player_protocol::{Command, Response, Track};

  let directory = tempfile::tempdir()?;
  fs::create_dir(directory.path().join("cache"))?;
  let source = directory.path().join("tone.wav");
  let tagged = directory.path().join("tagged.flac");
  test_wave(&source)?;
  let status = std::process::Command::new("ffmpeg")
    .args(["-nostdin", "-v", "error", "-i"])
    .arg(&source)
    .args(["-metadata", "title=Song", "-metadata", "artist=Someone"])
    .args(["-metadata", "album=Record", "-metadata", "track=3/9"])
    .args([
      "-metadata",
      "album_artist=Various",
      "-metadata",
      "date=2001",
    ])
    .arg(&tagged)
    .status()?;
  assert!(status.success());
  let tracks = |player: &crate::player::Player| -> Vec<Track> {
    match player.library_page(None) {
      Response::Library { tracks, .. } => tracks,
      _ => Vec::new(),
    }
  };
  let ready = |count: usize| {
    move |state: &player_protocol::Snapshot| {
      state
        .library
        .is_some_and(|library| library.revision > 0 && library.pending == 0)
        && state.tracks.len() == count
    }
  };

  let mut player = start_player(directory.path())?;
  player.handle(Command::Enqueue {
    paths: vec![source, tagged.clone()],
    play: false,
  })?;
  let started = Instant::now();
  while tracks(&player).len() != 2 {
    ensure!(started.elapsed() < Duration::from_secs(4), "tags not read");
    thread::sleep(Duration::from_millis(10));
  }
  wait_until(&mut player, ready(2))?;
  let track = tracks(&player).remove(0);
  assert_eq!(track.path, tagged);
  assert_eq!(track.title.as_deref(), Some("Song"));
  assert_eq!(track.album_artist.as_deref(), Some("Various"));
  assert_eq!(
    (track.track, track.date.as_deref()),
    (Some(3), Some("2001"))
  );

  player.handle(Command::Remove { index: 0 })?;
  let started = Instant::now();
  while tracks(&player).len() != 1 {
    ensure!(
      started.elapsed() < Duration::from_secs(4),
      "track not forgotten"
    );
    thread::sleep(Duration::from_millis(10));
  }
  Ok(())
}

/// Renders a source through a sound chain and returns 48 kHz stereo frames.
fn render(source: &str, effects: Effects) -> Result<Vec<[f32; 2]>> {
  let mut chain = sound_chain(Filter::Off, None, effects)?;
  if chain.is_empty() {
    chain = "anull".to_owned();
  }
  let output = std::process::Command::new("ffmpeg")
    .args(["-nostdin", "-v", "error", "-f", "lavfi", "-i", source])
    .args(["-filter_complex", &chain, "-ac", "2", "-ar", "48000"])
    .args(["-f", "f32le", "-"])
    .output()?;
  ensure!(
    output.status.success(),
    "{}",
    String::from_utf8_lossy(&output.stderr)
  );
  let (samples, _) = output.stdout.as_chunks::<4>();
  let samples: Vec<_> = samples.iter().copied().map(f32::from_le_bytes).collect();
  Ok(samples.as_chunks::<2>().0.to_vec())
}

fn level(frames: &[[f32; 2]], from: f64, to: f64) -> f64 {
  let range = (from * 48_000.0) as usize..(to * 48_000.0) as usize;
  let frames = &frames[range];
  let power: f64 = frames
    .iter()
    .flatten()
    .map(|sample| f64::from(*sample).powi(2))
    .sum();
  (power / (frames.len() * 2) as f64).sqrt()
}

#[test]
fn echo_repeats_and_reverb_decays_without_changing_loudness() -> Result<()> {
  let click = "aevalsrc='if(between(t,0.5,0.502),0.8,0)':d=6:s=44100";
  let echo = Effects {
    echo: 50,
    delay: 400,
    feedback: 50,
    ..Effects::default()
  };
  let frames = render(click, echo)?;
  let [first, second] = [0.9, 1.3].map(|time| level(&frames, time, time + 0.01));
  assert!((second / first - 0.5).abs() < 0.05, "{first} {second}");
  assert!(level(&frames, 0.6, 0.85) < first / 1000.0);

  let reverb = |space| Effects {
    reverb: 100,
    space,
    ..Effects::default()
  };
  let tail = |space| -> Result<f64> { Ok(level(&render(click, reverb(space))?, 1.5, 2.0)) };
  let [room, hall, cathedral] = [
    tail(Space::Room)?,
    tail(Space::Hall)?,
    tail(Space::Cathedral)?,
  ];
  assert!(
    room * 10.0 < hall && hall * 1.5 < cathedral,
    "{room} {hall} {cathedral}"
  );

  let noise = "anoisesrc=a=0.3:d=6:r=48000:c=pink:seed=4";
  let dry = level(&render(noise, Effects::default())?, 3.0, 5.0);
  let both = Effects {
    echo: 50,
    ..reverb(Space::Hall)
  };
  let wet = level(&render(noise, both)?, 3.0, 5.0);
  let change = 20.0 * (wet / dry).log10();
  assert!(
    change.abs() < 2.0,
    "effects changed loudness by {change} dB"
  );
  Ok(())
}

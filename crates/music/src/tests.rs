use std::{
  fs,
  path::Path,
  thread,
  time::{Duration, Instant},
};

use anyhow::{Result, ensure};
use player_core::Filter;

use crate::{
  engine::{Engine, Event},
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
      Some(Event::Failed(_, error)) => anyhow::bail!("{error}"),
      None => thread::sleep(Duration::from_millis(10)),
      _ => {}
    }
    ensure!(
      started.elapsed() < Duration::from_secs(4),
      "libmpv did not decode the test track"
    );
  }
  assert!((duration.unwrap_or(0.0) - 1.0).abs() < 0.05);
  engine.set_filter(Filter::Bass)?;
  engine.set_filter(Filter::Voice)?;
  engine.set_equalizer([4, -3, 2, 0, 0])?;
  assert!(engine.set_equalizer([13, 0, 0, 0, 0]).is_err());
  engine.set_filter(Filter::Off)?;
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
        Some(Event::Failed(_, error)) => anyhow::bail!("{extension}: {error}"),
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

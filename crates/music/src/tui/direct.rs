use std::{
  fs,
  path::PathBuf,
  sync::mpsc::{Receiver, RecvTimeoutError, SyncSender},
  thread,
};

use anyhow::{Context, Result, bail};
use player_protocol::Playback;

use super::{
  Action, FRAME_INTERVAL, Update, dispatch, has_terminal, receive_state, run_command, run_ui,
};
use crate::player::Player;

pub fn play_file(path: PathBuf) -> Result<()> {
  let cache = dirs::cache_dir()
    .context("cannot find the cache directory")?
    .join("music");
  fs::create_dir_all(&cache)?;
  if !has_terminal() {
    return play(path, cache, None);
  }
  run_ui(true, |commands, output| {
    thread::Builder::new()
      .name("music-tui-direct".to_owned())
      .spawn(move || {
        let result = play(path, cache, Some((&commands, &output)));
        let _ = output.send(Update::Finished(result));
      })?;
    Ok(())
  })
}

fn play(
  path: PathBuf,
  cache: PathBuf,
  ui: Option<(&Receiver<Action>, &SyncSender<Update>)>,
) -> Result<()> {
  let mut player = Player::direct(path, cache)?;
  let mut cover = None;
  let mut previous = None;
  loop {
    player.tick()?;
    let state = player.snapshot();
    if state.playback == Playback::Stopped {
      if let Some(error) = state.error {
        bail!("{error}");
      }
      return Ok(());
    }
    let Some((commands, output)) = ui else {
      thread::sleep(FRAME_INTERVAL);
      continue;
    };
    if previous.as_ref() != Some(&state) {
      previous = Some(state.clone());
      if !receive_state(Box::new(state), &mut cover, output) {
        return Ok(());
      }
    }
    match commands.recv_timeout(FRAME_INTERVAL) {
      Ok(action) => {
        if !dispatch(action, output, |action| {
          let command = action.resolve(|| Ok(player.snapshot()))?;
          run_command(command, |command| player.handle(command))
        }) {
          return Ok(());
        }
      }
      Err(RecvTimeoutError::Disconnected) => return Ok(()),
      Err(RecvTimeoutError::Timeout) => {}
    }
  }
}

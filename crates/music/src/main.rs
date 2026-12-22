#![deny(unsafe_code)]

#[cfg(pipewire)]
#[allow(unsafe_code)]
mod capture;
#[allow(unsafe_code)]
mod engine;
mod ipc;
mod library;
#[allow(unsafe_code)]
mod media;
mod mpris;
mod paths;
mod player;
mod server;
mod spectrum_analysis;
mod tui;

use std::{env, path::PathBuf};

use anyhow::{Result, ensure};
use clap::{Parser, Subcommand, ValueEnum};
use player_core::{Effects, Filter, Repeat, Space};
use player_protocol::Command;

use crate::paths::{Paths, media_files, user_path};

#[derive(Parser)]
#[command(
  version,
  args_conflicts_with_subcommands = true,
  subcommand_precedence_over_arg = true,
  about = "Cratewave, a terminal music player with a persistent background server"
)]
struct Args {
  /// Play one local file in the foreground.
  file: Option<PathBuf>,
  #[command(subcommand)]
  action: Option<Action>,
}

#[derive(Subcommand)]
enum Action {
  /// Open a terminal client.
  Tui,
  /// Play the selected track, or add files and folders and play the first requested track.
  Play {
    files: Vec<PathBuf>,
  },
  /// Add files and folders to the end of the queue.
  Enqueue {
    #[arg(required = true)]
    files: Vec<PathBuf>,
  },
  Pause,
  Toggle,
  Stop,
  Next,
  Previous,
  Seek {
    seconds: f64,
  },
  Select {
    entry: usize,
  },
  Remove {
    entry: usize,
  },
  Move {
    from: usize,
    to: usize,
  },
  Volume {
    value: f64,
  },
  Filter {
    preset: Preset,
  },
  /// Change reverb and echo. Options you leave out keep their value.
  Effects {
    /// Turn off every effect before applying the other options.
    #[arg(long)]
    off: bool,
    /// Reverb level from 0 to 100.
    #[arg(long)]
    reverb: Option<u8>,
    #[arg(long)]
    space: Option<SpaceSize>,
    /// Echo level from 0 to 100.
    #[arg(long)]
    echo: Option<u8>,
    /// Milliseconds between echoes, from 50 to 1000.
    #[arg(long)]
    delay: Option<u16>,
    /// Percentage each echo keeps from the previous one, from 0 to 80.
    #[arg(long)]
    feedback: Option<u8>,
  },
  Repeat {
    mode: LoopMode,
  },
  Shuffle {
    #[arg(action = clap::ArgAction::Set)]
    enabled: bool,
  },
  #[command(subcommand)]
  Playlist(Playlist),
  /// Print the current player state as JSON.
  Status,
  /// Save the session and stop the background server.
  Shutdown,
  /// Save the session and restart the server with this build.
  Restart,
  #[command(hide = true)]
  Serve {
    #[arg(long)]
    detach: bool,
  },
}

#[derive(Subcommand)]
enum Playlist {
  List,
  Save {
    name: String,
  },
  /// Create a playlist from a folder without replacing the queue.
  Import {
    name: String,
    folder: PathBuf,
  },
  Load {
    name: String,
  },
  Delete {
    name: String,
  },
}

#[derive(Clone, ValueEnum)]
enum Preset {
  Off,
  Bass,
  Voice,
}

#[derive(Clone, ValueEnum)]
enum SpaceSize {
  Room,
  Hall,
  Cathedral,
}

#[derive(Clone, ValueEnum)]
enum LoopMode {
  Off,
  Track,
  Queue,
}

fn entry(number: usize) -> Result<usize> {
  ensure!(number > 0, "queue entries start at 1");
  Ok(number - 1)
}

fn main() -> Result<()> {
  let args = Args::parse();
  if let Some(file) = args.file {
    let path = user_path(file, &env::current_dir()?)?;
    return tui::play_file(paths::local_file(&path)?);
  }
  let paths = Paths::discover()?;
  let socket = paths.socket();
  let command = match args.action.unwrap_or(Action::Tui) {
    Action::Serve { detach } => return server::run(paths, detach),
    Action::Tui => {
      tui::require_terminal()?;
      server::ensure_running(&paths)?;
      return tui::run(&socket);
    }
    Action::Status => {
      println!("{}", serde_json::to_string_pretty(&ipc::status(&socket)?)?);
      return Ok(());
    }
    Action::Playlist(Playlist::List) => {
      for (name, count) in ipc::status(&socket)?.playlists {
        println!("{name}\t{count}");
      }
      return Ok(());
    }
    Action::Shutdown => {
      ipc::send(&socket, Command::Shutdown)?;
      return Ok(());
    }
    Action::Restart => return server::restart(&paths),
    Action::Play { files } if files.is_empty() => Command::Play,
    Action::Play { files } => Command::Enqueue {
      paths: media_files(files, &env::current_dir()?)?,
      play: true,
    },
    Action::Enqueue { files } => Command::Enqueue {
      paths: media_files(files, &env::current_dir()?)?,
      play: false,
    },
    Action::Pause => Command::Pause,
    Action::Toggle => Command::Toggle,
    Action::Stop => Command::Stop,
    Action::Next => Command::Next,
    Action::Previous => Command::Previous,
    Action::Seek { seconds } => Command::Seek { seconds },
    Action::Select { entry: number } => Command::Select {
      index: entry(number)?,
    },
    Action::Remove { entry: number } => Command::Remove {
      index: entry(number)?,
    },
    Action::Move { from, to } => Command::Move {
      from: entry(from)?,
      to: entry(to)?,
    },
    Action::Volume { value } => Command::Volume { value },
    Action::Filter { preset } => Command::Filter {
      preset: match preset {
        Preset::Off => Filter::Off,
        Preset::Bass => Filter::Bass,
        Preset::Voice => Filter::Voice,
      },
    },
    Action::Effects {
      off,
      reverb,
      space,
      echo,
      delay,
      feedback,
    } => {
      server::ensure_running(&paths)?;
      let mut effects = ipc::status(&socket)?.effects;
      if off {
        effects = Effects {
          reverb: 0,
          echo: 0,
          ..effects
        };
      }
      effects.reverb = reverb.unwrap_or(effects.reverb);
      effects.echo = echo.unwrap_or(effects.echo);
      effects.delay = delay.unwrap_or(effects.delay);
      effects.feedback = feedback.unwrap_or(effects.feedback);
      if let Some(space) = space {
        effects.space = match space {
          SpaceSize::Room => Space::Room,
          SpaceSize::Hall => Space::Hall,
          SpaceSize::Cathedral => Space::Cathedral,
        };
      }
      Command::Effects { effects }
    }
    Action::Repeat { mode } => Command::Repeat {
      mode: match mode {
        LoopMode::Off => Repeat::Off,
        LoopMode::Track => Repeat::Track,
        LoopMode::Queue => Repeat::Queue,
      },
    },
    Action::Shuffle { enabled } => Command::Shuffle { enabled },
    Action::Playlist(Playlist::Save { name }) => Command::Save { name },
    Action::Playlist(Playlist::Import { name, folder }) => {
      let base = env::current_dir()?;
      let folder = user_path(folder, &base)?;
      ensure!(folder.is_dir(), "{} is not a directory", folder.display());
      Command::ImportPlaylist {
        name,
        paths: media_files(vec![folder], &base)?,
      }
    }
    Action::Playlist(Playlist::Load { name }) => Command::Load { name },
    Action::Playlist(Playlist::Delete { name }) => Command::Delete { name },
  };
  server::ensure_running(&paths)?;
  ipc::send(&socket, command)?;
  Ok(())
}

#[cfg(test)]
mod tests;

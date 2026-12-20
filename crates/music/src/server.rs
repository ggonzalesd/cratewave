use std::{
  fs::{self, OpenOptions},
  io::{self, BufReader},
  os::unix::{
    fs::FileTypeExt,
    net::{UnixListener, UnixStream},
  },
  path::Path,
  process::{Command as Process, Stdio},
  sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
  },
  thread,
  time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use player_protocol::{Command, Request, Response, VERSION};

use crate::{ipc, mpris, paths::Paths, player::Player};

pub fn ensure_running(paths: &Paths) -> Result<()> {
  let socket = paths.socket();
  if connect(&socket)? {
    return Ok(());
  }
  paths.prepare()?;
  let stderr = OpenOptions::new()
    .create(true)
    .append(true)
    .open(paths.state.join("server.log"))?;
  let mut child = Process::new(std::env::current_exe()?)
    .arg("serve")
    .arg("--detach")
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(stderr)
    .spawn()
    .context("cannot launch the music server")?;
  let deadline = Instant::now() + Duration::from_secs(8);
  let mut child_status = None;
  loop {
    if connect(&socket)? {
      return Ok(());
    }
    if child_status.is_none() {
      child_status = child.try_wait()?;
    }
    ensure!(
      Instant::now() < deadline && child_status.is_none_or(|status| status.success()),
      "server did not start; see {}",
      paths.state.join("server.log").display()
    );
    thread::sleep(Duration::from_millis(50));
  }
}

fn connect(socket: &Path) -> Result<bool> {
  match UnixStream::connect(socket) {
    Ok(stream) => {
      ipc::exchange(stream, Command::Status)?;
      Ok(true)
    }
    Err(error)
      if matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
      ) =>
    {
      Ok(false)
    }
    Err(error) => Err(error.into()),
  }
}

struct SocketPath(std::path::PathBuf);

impl Drop for SocketPath {
  fn drop(&mut self) {
    let _ = fs::remove_file(&self.0);
  }
}

pub fn run(paths: Paths, detach: bool) -> Result<()> {
  if detach {
    nix::unistd::setsid()?;
  }
  paths.prepare()?;
  let lock = OpenOptions::new()
    .create(true)
    .truncate(false)
    .write(true)
    .open(paths.runtime.join("server.lock"))?;
  match lock.try_lock() {
    Ok(()) => {}
    Err(std::fs::TryLockError::WouldBlock) => return Ok(()),
    Err(error) => return Err(error.into()),
  }
  let socket = paths.socket();
  match fs::symlink_metadata(&socket) {
    Ok(metadata) => {
      ensure!(
        metadata.file_type().is_socket(),
        "{} is not a socket",
        socket.display()
      );
      fs::remove_file(&socket)?;
    }
    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
    Err(error) => return Err(error.into()),
  }
  let mut player = Player::new(paths.state.join("session.json"), paths.cache)?;
  let listener = UnixListener::bind(&socket)?;
  let _remove_socket = SocketPath(socket.clone());
  listener.set_nonblocking(true)?;

  let stopping = Arc::new(AtomicBool::new(false));
  for signal in [signal_hook::consts::SIGINT, signal_hook::consts::SIGTERM] {
    signal_hook::flag::register(signal, Arc::clone(&stopping))?;
  }
  let mut mpris = match mpris::Service::start(socket) {
    Ok(service) => Some(service),
    Err(error) => {
      eprintln!("MPRIS unavailable: {error:#}");
      None
    }
  };
  while !stopping.load(Ordering::Relaxed) {
    if let Err(error) = player.tick() {
      player.save()?;
      return Err(error);
    }
    match listener.accept() {
      Ok((stream, _)) => {
        if let Err(error) = serve_client(stream, &mut player, &stopping, mpris.as_ref()) {
          eprintln!("IPC: {error:#}");
        }
      }
      Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
        thread::sleep(Duration::from_millis(25))
      }
      Err(error) => return Err(error.into()),
    }
    if let Some(service) = &mut mpris {
      service.publish(player.snapshot());
    }
  }
  player.save()
}

fn serve_client(
  mut stream: UnixStream,
  player: &mut Player,
  stopping: &AtomicBool,
  mpris: Option<&mpris::Service>,
) -> Result<()> {
  ipc::configure(&stream, Duration::from_millis(500))?;
  let request = ipc::read_line::<Request>(&mut BufReader::new(&stream));
  let response = match request {
    Ok(request) if request.version != VERSION => Response::Error {
      message: format!(
        "protocol version {} is unsupported, expected {VERSION}",
        request.version
      ),
    },
    Ok(request) => match request.command {
      Command::Status => Response::State {
        state: Box::new(player.snapshot()),
      },
      Command::Shutdown => {
        stopping.store(true, Ordering::Relaxed);
        Response::Ok
      }
      command => {
        let seek = matches!(command, Command::Seek { .. } | Command::SeekRelative { .. });
        match player.handle(command) {
          Ok(()) => {
            if seek && let Some(service) = mpris {
              service.seeked(player.snapshot().position);
            }
            Response::Ok
          }
          Err(error) => Response::Error {
            message: error.to_string(),
          },
        }
      }
    },
    Err(error) => Response::Error {
      message: error.to_string(),
    },
  };
  ipc::write_line(&mut stream, &response)
}

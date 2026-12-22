use std::{
  fs::{self, OpenOptions},
  io::{self, BufReader},
  os::unix::{
    fs::{FileTypeExt, MetadataExt},
    net::{UnixListener, UnixStream},
  },
  path::Path,
  process::{Command as Process, Stdio},
  sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc::{self, SyncSender},
  },
  thread,
  time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use player_protocol::{Command, Playback, Request, Response, Snapshot, VERSION};

use crate::{
  ipc, mpris,
  paths::{Paths, executable_id},
  player::Player,
};

const SUBSCRIBERS_LIMIT: usize = 16;
const HEARTBEAT: Duration = Duration::from_secs(2);
const START_TIMEOUT: Duration = Duration::from_secs(8);
const POLL_INTERVAL: Duration = Duration::from_millis(50);

pub fn build_matches(state: &Snapshot, executable: Option<[u64; 2]>) -> bool {
  match (
    option_env!("CRATEWAVE_BUILD_REVISION"),
    state.server_revision.as_deref(),
  ) {
    (Some(client), Some(server)) => {
      client == server && state.server_version.as_deref() == Some(env!("CARGO_PKG_VERSION"))
    }
    _ => executable.is_none() || executable == state.server_executable,
  }
}

pub fn restart(paths: &Paths) -> Result<()> {
  let socket = paths.socket();
  if let Some(previous) = socket_id(&socket)?
    && let Some(stream) = connect_socket(&socket)?
  {
    ipc::exchange(stream, Command::Shutdown)?;
    let deadline = Instant::now() + START_TIMEOUT;
    while socket_id(&socket)? == Some(previous) {
      ensure!(
        Instant::now() < deadline,
        "the previous Cratewave server is still stopping"
      );
      thread::sleep(POLL_INTERVAL);
    }
  }
  ensure_running(paths)?;
  ensure!(
    build_matches(&ipc::status(&socket)?, executable_id()),
    "a different Cratewave build started the server; retry from the intended version"
  );
  println!("Cratewave server ready");
  Ok(())
}

fn socket_id(path: &Path) -> io::Result<Option<[u64; 2]>> {
  match fs::symlink_metadata(path) {
    Ok(metadata) => Ok(Some([metadata.dev(), metadata.ino()])),
    Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
    Err(error) => Err(error),
  }
}

#[derive(Default)]
struct Subscriptions {
  clients: Vec<SyncSender<Arc<Response>>>,
  last: Option<(Snapshot, Instant)>,
}

impl Subscriptions {
  fn add(&mut self, mut stream: UnixStream) -> Result<()> {
    if self.clients.len() >= SUBSCRIBERS_LIMIT {
      return ipc::write_line(
        &mut stream,
        &Response::Error {
          message: "too many state subscribers".to_owned(),
        },
      );
    }
    let (send, updates) = mpsc::sync_channel::<Arc<Response>>(2);
    thread::Builder::new()
      .name("music-state-subscriber".to_owned())
      .spawn(move || {
        while let Ok(response) = updates.recv() {
          if ipc::write_line(&mut stream, &*response).is_err() {
            break;
          }
        }
      })?;
    self.clients.push(send);
    // Send current state on the next publish even if the player is idle.
    self.last = None;
    Ok(())
  }

  fn publish(&mut self, state: &mut Snapshot) {
    let now = Instant::now();
    if let Some((last, sent_at)) = &self.last {
      let age = now.duration_since(*sent_at);
      let position = std::mem::replace(&mut state.position, last.position);
      let same = state == last;
      state.position = position;
      let advance = if last.playback == Playback::Playing {
        age.as_secs_f64()
      } else {
        0.0
      };
      let expected = (last.position + advance).min(last.duration.unwrap_or(f64::INFINITY));
      let tolerance = if last.playback == Playback::Playing {
        0.35
      } else {
        0.0
      };
      if same && (position - expected).abs() <= tolerance && age < HEARTBEAT {
        return;
      }
    }
    let snapshot = state.clone();
    let response = Arc::new(Response::State {
      state: Box::new(snapshot.clone()),
    });
    self
      .clients
      .retain(|client| client.try_send(Arc::clone(&response)).is_ok());
    self.last = Some((snapshot, now));
  }
}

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
    .context("cannot launch the Cratewave server")?;
  let deadline = Instant::now() + START_TIMEOUT;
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
    thread::sleep(POLL_INTERVAL);
  }
}

fn connect(socket: &Path) -> Result<bool> {
  if let Some(stream) = connect_socket(socket)? {
    ipc::exchange(stream, Command::Status)?;
    return Ok(true);
  }
  Ok(false)
}

fn connect_socket(socket: &Path) -> Result<Option<UnixStream>> {
  match UnixStream::connect(socket) {
    Ok(stream) => Ok(Some(stream)),
    Err(error)
      if matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
      ) =>
    {
      Ok(None)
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
  let mut subscriptions = Subscriptions::default();
  while !stopping.load(Ordering::Relaxed) {
    if let Err(error) = player.tick() {
      player.save()?;
      return Err(error);
    }
    match listener.accept() {
      Ok((stream, _)) => {
        if let Err(error) = serve_client(
          stream,
          &mut player,
          &stopping,
          mpris.as_ref(),
          &mut subscriptions,
        ) {
          eprintln!("IPC: {error:#}");
        }
      }
      Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
        thread::sleep(Duration::from_millis(25))
      }
      Err(error) => return Err(error.into()),
    }
    if mpris.is_some() || !subscriptions.clients.is_empty() {
      let mut state = player.snapshot();
      if !subscriptions.clients.is_empty() {
        subscriptions.publish(&mut state);
      }
      if let Some(service) = &mut mpris {
        service.publish(state);
      }
    }
  }
  player.save()
}

fn serve_client(
  mut stream: UnixStream,
  player: &mut Player,
  stopping: &AtomicBool,
  mpris: Option<&mpris::Service>,
  subscriptions: &mut Subscriptions,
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
      Command::Subscribe => return subscriptions.add(stream),
      Command::Library { after } => player.library_page(after),
      Command::Shutdown => match player.save() {
        Ok(()) => {
          stopping.store(true, Ordering::Relaxed);
          Response::OK
        }
        Err(error) => Response::Error {
          message: error.to_string(),
        },
      },
      command => {
        let seek = matches!(command, Command::Seek { .. } | Command::SeekRelative { .. });
        match player.handle(command) {
          Ok(response) => {
            if seek {
              subscriptions.last = None;
              if let Some(service) = mpris {
                service.seeked(player.snapshot().position);
              }
            }
            response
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

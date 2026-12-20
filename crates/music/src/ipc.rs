use std::{
  io::{self, BufRead, BufReader, Read, Write},
  os::unix::net::UnixStream,
  path::Path,
  time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use player_protocol::{Command, Request, Response, Snapshot, VERSION};
use serde::{Serialize, de::DeserializeOwned};

pub const TIMEOUT: Duration = Duration::from_secs(4);
const MAX_FRAME: u64 = 8 * 1024 * 1024;

pub fn configure(stream: &UnixStream, timeout: Duration) -> io::Result<()> {
  stream.set_read_timeout(Some(timeout))?;
  stream.set_write_timeout(Some(timeout))
}

pub fn write_line(stream: &mut UnixStream, value: &impl Serialize) -> Result<()> {
  let mut line = serde_json::to_vec(value)?;
  ensure!((line.len() as u64) < MAX_FRAME, "IPC message is too large");
  line.push(b'\n');
  stream.write_all(&line)?;
  Ok(())
}

pub fn read_line<T: DeserializeOwned>(reader: &mut impl BufRead) -> Result<T> {
  let mut line = Vec::new();
  reader.take(MAX_FRAME).read_until(b'\n', &mut line)?;
  ensure!(line.last() == Some(&b'\n'), "incomplete IPC message");
  Ok(serde_json::from_slice(&line)?)
}

pub fn exchange(mut stream: UnixStream, command: Command) -> Result<Response> {
  configure(&stream, TIMEOUT)?;
  request(&mut stream, command)?;
  match read_line(&mut BufReader::new(stream))? {
    Response::Error { message } => bail!("{message}"),
    response => Ok(response),
  }
}

fn request(stream: &mut UnixStream, command: Command) -> Result<()> {
  write_line(
    stream,
    &Request {
      version: VERSION,
      command,
    },
  )
}

pub fn subscribe(path: &Path) -> Result<BufReader<UnixStream>> {
  let mut stream = UnixStream::connect(path)?;
  configure(&stream, TIMEOUT)?;
  request(&mut stream, Command::Subscribe)?;
  Ok(BufReader::new(stream))
}

pub fn send(path: &Path, command: Command) -> Result<Response> {
  exchange(
    UnixStream::connect(path).with_context(|| format!("cannot connect to {}", path.display()))?,
    command,
  )
}

pub fn status(path: &Path) -> Result<Snapshot> {
  match send(path, Command::Status)? {
    Response::State { state } => Ok(*state),
    _ => bail!("server did not return state"),
  }
}

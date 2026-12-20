use std::{
  env, fs, io,
  os::unix::fs::{DirBuilderExt, MetadataExt},
  path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use nix::unistd::geteuid;

pub struct Paths {
  pub runtime: PathBuf,
  pub state: PathBuf,
  pub cache: PathBuf,
}

impl Paths {
  pub fn discover() -> Result<Self> {
    let runtime = env::var_os("XDG_RUNTIME_DIR")
      .map(PathBuf::from)
      .filter(|dir| dir.is_absolute())
      .context("XDG_RUNTIME_DIR must be set to an absolute path")?
      .join("music");
    Ok(Self {
      runtime,
      state: dirs::state_dir()
        .context("cannot find the state directory")?
        .join("music"),
      cache: dirs::cache_dir()
        .context("cannot find the cache directory")?
        .join("music"),
    })
  }

  pub fn socket(&self) -> PathBuf {
    self.runtime.join("control.sock")
  }

  pub fn prepare(&self) -> Result<()> {
    match fs::DirBuilder::new().mode(0o700).create(&self.runtime) {
      Ok(()) => {}
      Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
      Err(error) => return Err(error.into()),
    }
    let metadata = fs::symlink_metadata(&self.runtime)?;
    ensure!(
      metadata.is_dir() && metadata.uid() == geteuid().as_raw() && metadata.mode() & 0o777 == 0o700,
      "{} must be a private directory owned by the current user",
      self.runtime.display()
    );
    fs::create_dir_all(&self.state)?;
    fs::create_dir_all(&self.cache)?;
    Ok(())
  }
}

pub fn local_files(paths: Vec<PathBuf>) -> Result<Vec<PathBuf>> {
  paths
    .into_iter()
    .map(|path| {
      let path = path
        .canonicalize()
        .with_context(|| format!("cannot open {}", path.display()))?;
      ensure!(path.is_file(), "{} is not a file", path.display());
      ensure!(
        path.to_str().is_some(),
        "{} is not a UTF-8 path",
        path.display()
      );
      Ok(path)
    })
    .collect()
}

pub fn write_atomic(destination: &Path, data: &[u8]) -> Result<()> {
  let temp = destination.with_extension("tmp");
  fs::write(&temp, data)?;
  fs::rename(&temp, destination)?;
  Ok(())
}

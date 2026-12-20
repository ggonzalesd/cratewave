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

pub fn local_file(path: &Path) -> Result<PathBuf> {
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
}

pub fn local_files(paths: Vec<PathBuf>) -> Result<Vec<PathBuf>> {
  paths.iter().map(|path| local_file(path)).collect()
}

pub fn user_path(path: PathBuf, base: &Path) -> Result<PathBuf> {
  if let Ok(relative) = path.strip_prefix("~/") {
    Ok(
      dirs::home_dir()
        .context("cannot find home directory")?
        .join(relative),
    )
  } else {
    Ok(base.join(path))
  }
}

pub fn media_files(paths: Vec<PathBuf>, base: &Path) -> Result<Vec<PathBuf>> {
  let mut files = Vec::new();
  for path in paths {
    let path = user_path(path, base)?;
    if path.is_dir() {
      let mut discovered = Vec::new();
      scan_directory(&path, &mut discovered)?;
      ensure!(
        !discovered.is_empty(),
        "no media files found in {}",
        path.display()
      );
      discovered.sort_unstable();
      files.extend(discovered);
    } else {
      files.push(path);
    }
  }
  local_files(files)
}

fn scan_directory(path: &Path, files: &mut Vec<PathBuf>) -> Result<()> {
  let mut pending = vec![path.to_owned()];
  while let Some(directory) = pending.pop() {
    for entry in
      fs::read_dir(&directory).with_context(|| format!("cannot read {}", directory.display()))?
    {
      let entry = entry?;
      let kind = entry.file_type()?;
      let path = entry.path();
      if kind.is_dir() {
        pending.push(path);
      } else if kind.is_file()
        && path
          .extension()
          .and_then(|ext| ext.to_str())
          .is_some_and(|ext| {
            matches!(
              ext.to_ascii_lowercase().as_str(),
              "aac"
                | "ac3"
                | "aif"
                | "aiff"
                | "alac"
                | "ape"
                | "avi"
                | "flac"
                | "m4a"
                | "m4b"
                | "mka"
                | "mkv"
                | "mov"
                | "mp3"
                | "mp4"
                | "mpeg"
                | "mpg"
                | "oga"
                | "ogg"
                | "opus"
                | "wav"
                | "webm"
                | "wma"
                | "wv"
            )
          })
      {
        files.push(path);
      }
    }
  }
  Ok(())
}

pub fn executable_id() -> Option<[u64; 2]> {
  let metadata = fs::metadata("/proc/self/exe").ok()?;
  Some([metadata.dev(), metadata.ino()])
}

pub fn write_atomic(destination: &Path, data: &[u8]) -> Result<()> {
  let temp = destination.with_added_extension(format!("{}.tmp", std::process::id()));
  fs::write(&temp, data)?;
  fs::rename(&temp, destination)?;
  Ok(())
}

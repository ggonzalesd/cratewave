use std::{
  collections::HashSet,
  env, fs,
  io::{self, Read},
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

const MEDIA_EXTENSIONS: [&str; 48] = [
  "3gp", "aac", "ac3", "aif", "aifc", "aiff", "alac", "amr", "ape", "au", "avi", "caf", "dff",
  "dsf", "dts", "eac3", "flac", "flv", "m2ts", "m4a", "m4b", "m4v", "mka", "mkv", "mov", "mp1",
  "mp2", "mp3", "mp4", "mpc", "mpeg", "mpg", "mts", "oga", "ogg", "ogv", "opus", "snd", "spx",
  "tak", "ts", "tta", "w64", "wav", "webm", "wma", "wmv", "wv",
];

fn is_media(path: &Path) -> bool {
  let Some(extension) = path.extension().and_then(|extension| extension.to_str()) else {
    return false;
  };
  let extension = extension.to_ascii_lowercase();
  // TypeScript shares this extension. MPEG-TS packets always start with 0x47.
  if extension == "ts" {
    let mut sync = [0];
    return fs::File::open(path)
      .and_then(|mut file| file.read_exact(&mut sync))
      .is_ok_and(|()| sync == [0x47]);
  }
  MEDIA_EXTENSIONS.contains(&extension.as_str())
}

fn scan_directory(path: &Path, files: &mut Vec<PathBuf>) -> Result<()> {
  let mut pending = vec![path.to_owned()];
  let mut visited = HashSet::new();
  while let Some(directory) = pending.pop() {
    // Symbolic links can point back to a folder that was already scanned.
    let metadata =
      fs::metadata(&directory).with_context(|| format!("cannot read {}", directory.display()))?;
    if !visited.insert((metadata.dev(), metadata.ino())) {
      continue;
    }
    for entry in
      fs::read_dir(&directory).with_context(|| format!("cannot read {}", directory.display()))?
    {
      let entry = entry?;
      let path = entry.path();
      let mut kind = entry.file_type()?;
      if kind.is_symlink() {
        let Ok(target) = fs::metadata(&path) else {
          continue;
        };
        kind = target.file_type();
      }
      if kind.is_dir() {
        pending.push(path);
      } else if kind.is_file() && is_media(&path) {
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

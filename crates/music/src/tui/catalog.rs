use std::{
  collections::{BTreeMap, HashMap, HashSet},
  path::{Path, PathBuf},
};

use player_protocol::Track;

const UNKNOWN_ARTIST: &str = "Unknown artist";
const UNKNOWN_ALBUM: &str = "Unknown album";

/// Tags for the queue, grouped by artist and album.
#[derive(Default)]
pub(super) struct Catalog {
  tags: HashMap<PathBuf, Track>,
  tracks: Vec<PathBuf>,
  /// Lowercase tags and path of each queue entry.
  search: Vec<String>,
  artists: BTreeMap<String, Artist>,
  artist: Option<String>,
  album: Option<String>,
  rows: Vec<Row>,
}

struct Artist {
  name: String,
  albums: BTreeMap<String, Album>,
}

impl Artist {
  fn summary(&self) -> String {
    let tracks = plural(
      self.albums.values().map(|album| album.tracks.len()).sum(),
      "track",
    );
    if self
      .albums
      .values()
      .all(|album| album.name == UNKNOWN_ALBUM)
    {
      return tracks;
    }
    format!("{} · {tracks}", plural(self.albums.len(), "album"))
  }
}

struct Album {
  name: String,
  date: Option<String>,
  tracks: Vec<usize>,
}

#[derive(Debug, PartialEq)]
pub(super) enum Row {
  Group { name: String, detail: String },
  Track(usize),
}

impl Catalog {
  pub(super) fn replace_tags(&mut self, tracks: Vec<Track>) {
    self.tags = tracks
      .into_iter()
      .map(|track| (track.path.clone(), track))
      .collect();
  }

  pub(super) fn tags(&self, path: &Path) -> Option<&Track> {
    self.tags.get(path)
  }

  pub(super) fn matches(&self, tracks: &[PathBuf]) -> bool {
    self.tracks == tracks
  }

  pub(super) fn rebuild(&mut self, tracks: &[PathBuf]) {
    self.tracks = tracks.to_vec();
    self.search.clear();
    self.artists.clear();
    let empty = Track::default();
    let known: HashSet<String> = self
      .tags
      .values()
      .filter_map(|track| track.artist.as_deref())
      .map(str::to_lowercase)
      .collect();
    for (index, path) in tracks.iter().enumerate() {
      let tags = self.tags.get(path).unwrap_or(&empty);
      let text = [
        &tags.title,
        &tags.artist,
        &tags.album_artist,
        &tags.album,
        &tags.date,
      ]
      .into_iter()
      .flatten()
      .fold(path.to_string_lossy().into_owned(), |text, tag| {
        text + "\n" + tag
      });
      self.search.push(text.to_lowercase());

      let artist = tags
        .album_artist
        .as_deref()
        .or(tags.artist.as_deref())
        .or_else(|| artist_in_filename(path, &known))
        .unwrap_or(UNKNOWN_ARTIST);
      let album = tags.album.as_deref().unwrap_or(UNKNOWN_ALBUM);
      let album = self
        .artists
        .entry(artist.to_lowercase())
        .or_insert_with(|| Artist {
          name: artist.to_owned(),
          albums: BTreeMap::new(),
        })
        .albums
        .entry(album.to_lowercase())
        .or_insert_with(|| Album {
          name: album.to_owned(),
          date: None,
          tracks: Vec::new(),
        });
      if album.date.is_none() {
        album.date.clone_from(&tags.date);
      }
      album.tracks.push(index);
    }
    for album in self
      .artists
      .values_mut()
      .flat_map(|artist| artist.albums.values_mut())
    {
      album.tracks.sort_by_key(|index| {
        let tags = self.tags.get(&tracks[*index]).unwrap_or(&empty);
        (
          tags.disc.unwrap_or(1),
          tags.track.unwrap_or(u32::MAX),
          *index,
        )
      });
    }
    self.update_rows();
  }

  /// Finds queue entries that contain every word of a lowercase query.
  pub(super) fn search(&self, query: &str) -> Vec<usize> {
    self
      .search
      .iter()
      .enumerate()
      .filter(|(_, text)| query.split_whitespace().all(|word| text.contains(word)))
      .map(|(index, _)| index)
      .collect()
  }

  pub(super) fn rows(&self) -> &[Row] {
    &self.rows
  }

  pub(super) fn at_root(&self) -> bool {
    self.artist.is_none()
  }

  pub(super) fn location(&self) -> Option<String> {
    let artist = self.artists.get(self.artist.as_ref()?)?;
    let album = self
      .album
      .as_ref()
      .and_then(|album| artist.albums.get(album));
    Some(match album {
      Some(album) if album.name != UNKNOWN_ALBUM => {
        format!("{} · {}", artist.name, album.name)
      }
      _ => artist.name.clone(),
    })
  }

  /// Opens the group at a row. Returns false when the row is not a group.
  pub(super) fn enter(&mut self, row: usize) -> bool {
    if self.album.is_some() {
      return false;
    }
    if let Some(artist) = self.artist.as_ref().and_then(|key| self.artists.get(key)) {
      let Some(key) = album_order(artist).nth(row).cloned() else {
        return false;
      };
      self.album = Some(key);
    } else {
      let Some(key) = self.artists.keys().nth(row).cloned() else {
        return false;
      };
      // A list with a single album would only add a step.
      let albums = &self.artists[&key].albums;
      self.album = albums.keys().next().filter(|_| albums.len() == 1).cloned();
      self.artist = Some(key);
    }
    self.update_rows();
    true
  }

  /// Closes the open group and returns the row it had.
  pub(super) fn leave(&mut self) -> Option<usize> {
    let artist = self.artists.get(self.artist.as_ref()?)?;
    let album = self.album.take().filter(|_| artist.albums.len() > 1);
    let row = if let Some(album) = album {
      album_order(artist).position(|key| *key == album)
    } else {
      let artist = self.artist.take()?;
      self.artists.keys().position(|key| *key == artist)
    };
    self.update_rows();
    Some(row.unwrap_or_default())
  }

  fn update_rows(&mut self) {
    // The open group disappears when its last track leaves the queue.
    let artist = self.artist.as_ref().and_then(|key| self.artists.get(key));
    if artist.is_none() {
      self.artist = None;
      self.album = None;
    }
    let album = artist
      .zip(self.album.as_ref())
      .and_then(|(artist, key)| artist.albums.get(key));
    if album.is_none() {
      self.album = None;
    }
    self.rows = match (artist, album) {
      (_, Some(album)) => album.tracks.iter().copied().map(Row::Track).collect(),
      (Some(artist), None) => album_order(artist)
        .map(|key| {
          let album = &artist.albums[key];
          let tracks = plural(album.tracks.len(), "track");
          Row::Group {
            name: album.name.clone(),
            detail: match &album.date {
              Some(date) => format!("{} · {tracks}", date.get(..4).unwrap_or(date)),
              None => tracks,
            },
          }
        })
        .collect(),
      (None, _) => self
        .artists
        .values()
        .map(|artist| Row::Group {
          name: artist.name.clone(),
          detail: artist.summary(),
        })
        .collect(),
    };
  }
}

/// Reads the artist from "Artist - Title" names. The parts are swapped when only the second one
/// is an artist in the tags of other tracks.
fn artist_in_filename<'a>(path: &'a Path, known: &HashSet<String>) -> Option<&'a str> {
  let (first, second) = path.file_stem()?.to_str()?.split_once(" - ")?;
  let [first, second] = [first.trim(), second.trim()];
  let artist = if !known.contains(&first.to_lowercase()) && known.contains(&second.to_lowercase()) {
    second
  } else {
    first
  };
  // A track number is not an artist.
  let has_name = artist.chars().any(char::is_alphabetic);
  has_name.then_some(artist)
}

/// Album keys from oldest to newest, with undated albums last.
fn album_order(artist: &Artist) -> impl Iterator<Item = &String> {
  let mut albums: Vec<_> = artist.albums.iter().collect();
  albums.sort_by_key(|(key, album)| (album.date.is_none(), album.date.as_deref(), *key));
  albums.into_iter().map(|(key, _)| key)
}

fn plural(count: usize, noun: &str) -> String {
  format!("{count} {noun}{}", if count == 1 { "" } else { "s" })
}

#[cfg(test)]
mod tests {
  use super::*;

  fn track(path: &str, artist: &str, album: &str, number: u32, date: &str) -> Track {
    Track {
      path: path.into(),
      title: Some(format!("Title {path}")),
      artist: Some(artist.to_owned()),
      album: Some(album.to_owned()),
      track: Some(number),
      date: Some(date.to_owned()),
      ..Track::default()
    }
  }

  #[test]
  fn library_groups_sorts_and_searches_the_queue() {
    let mut catalog = Catalog::default();
    let paths = ["b2", "b1", "a", "untagged"].map(PathBuf::from);
    catalog.replace_tags(vec![
      track("b2", "Björk", "Post", 2, "1995-06-13"),
      track("b1", "BJÖRK", "Post", 1, "1995"),
      track("a", "Björk", "Debut", 1, "1993"),
    ]);
    catalog.rebuild(&paths);
    assert_eq!(catalog.rows().len(), 2);
    assert_eq!(catalog.search("björk post"), [0, 1]);
    assert_eq!(catalog.search("untag"), [3]);

    assert!(catalog.enter(0));
    assert_eq!(
      catalog.rows()[0],
      Row::Group {
        name: "Debut".to_owned(),
        detail: "1993 · 1 track".to_owned()
      }
    );
    assert!(catalog.enter(1));
    assert_eq!(catalog.rows(), [Row::Track(1), Row::Track(0)]);
    assert!(!catalog.enter(0));
    assert_eq!(catalog.leave(), Some(1));

    catalog.leave();
    let paths = [
      "b1",
      "Debut Song - BJÖRK.mp3",
      "New Name - Song.mp3",
      "01 - Song.mp3",
    ];
    catalog.rebuild(&paths.map(PathBuf::from));
    let names: Vec<_> = catalog
      .rows()
      .iter()
      .map(|row| match row {
        Row::Group { name, .. } => name.as_str(),
        Row::Track(_) => "",
      })
      .collect();
    assert_eq!(names, ["BJÖRK", "New Name", UNKNOWN_ARTIST]);
    // The only album opens directly, and closing it returns to the artists.
    assert!(catalog.enter(1));
    assert_eq!(catalog.rows(), [Row::Track(2)]);
    assert_eq!(catalog.leave(), Some(1));
    assert!(catalog.enter(0));

    // Removing the artist's tracks closes the group.
    catalog.rebuild(&["untagged".into()]);
    assert!(catalog.at_root());
    assert_eq!(catalog.rows().len(), 1);
  }
}

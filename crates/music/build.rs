fn main() {
  let sources = ["native/mpv.c", "native/media.c"];
  let mut build = cc::Build::new();
  for library in [
    "mpv",
    "libavformat",
    "libavcodec",
    "libavutil",
    "libswresample",
  ] {
    let info = pkg_config::probe_library(library)
      .unwrap_or_else(|error| panic!("missing development files for {library}: {error}"));
    build.includes(info.include_paths);
  }
  for source in sources {
    println!("cargo:rerun-if-changed={source}");
    build.file(source);
  }
  println!("cargo:rustc-check-cfg=cfg(pipewire)");
  println!("cargo:rerun-if-changed=native/spectrum.c");
  if let Ok(info) = pkg_config::probe_library("libpipewire-0.3") {
    println!("cargo:rustc-cfg=pipewire");
    build.includes(info.include_paths).file("native/spectrum.c");
  }
  build.flag_if_supported("-std=c11").compile("music_native");
}

#include <mpv/client.h>
#include <stdint.h>

enum music_event {
  MUSIC_EVENT_NONE,
  MUSIC_EVENT_START,
  MUSIC_EVENT_LOADED,
  MUSIC_EVENT_FINISHED,
  MUSIC_EVENT_FAILED,
  MUSIC_EVENT_POSITION,
  MUSIC_EVENT_DURATION,
  MUSIC_EVENT_SHUTDOWN,
  MUSIC_EVENT_OTHER
};

int music_mpv_open(mpv_handle *handle, const char *path, int64_t *entry) {
  const char *arguments[] = {"loadfile", path, "replace", NULL};
  int result = mpv_command(handle, arguments);
  if (result < 0) {
    return result;
  }
  return mpv_get_property(handle, "playlist/0/id", MPV_FORMAT_INT64, entry);
}

int music_mpv_event(mpv_handle *handle, double *value, int *error, int64_t *entry) {
  mpv_event *event = mpv_wait_event(handle, 0);
  switch (event->event_id) {
    case MPV_EVENT_NONE:
      return MUSIC_EVENT_NONE;
    case MPV_EVENT_START_FILE: {
      const mpv_event_start_file *start = event->data;
      *entry = start->playlist_entry_id;
      return MUSIC_EVENT_START;
    }
    case MPV_EVENT_FILE_LOADED:
      return MUSIC_EVENT_LOADED;
    case MPV_EVENT_SHUTDOWN:
      return MUSIC_EVENT_SHUTDOWN;
    case MPV_EVENT_END_FILE: {
      const mpv_event_end_file *end = event->data;
      *entry = end->playlist_entry_id;
      if (end->reason == MPV_END_FILE_REASON_ERROR) {
        *error = end->error;
        return MUSIC_EVENT_FAILED;
      }
      if (end->reason == MPV_END_FILE_REASON_EOF) {
        return MUSIC_EVENT_FINISHED;
      }
      if (end->reason == MPV_END_FILE_REASON_REDIRECT) {
        *error = MPV_ERROR_UNSUPPORTED;
        return MUSIC_EVENT_FAILED;
      }
      break;
    }
    case MPV_EVENT_PROPERTY_CHANGE: {
      const mpv_event_property *property = event->data;
      if (property->format != MPV_FORMAT_DOUBLE || !property->data) {
        break;
      }
      *value = *(const double *)property->data;
      return event->reply_userdata == 1 ? MUSIC_EVENT_POSITION : MUSIC_EVENT_DURATION;
    }
    default:
      break;
  }
  return MUSIC_EVENT_OTHER;
}

int music_mpv_observe(mpv_handle *handle) {
  int result = mpv_observe_property(handle, 1, "time-pos", MPV_FORMAT_DOUBLE);
  if (result < 0) {
    return result;
  }
  return mpv_observe_property(handle, 2, "duration", MPV_FORMAT_DOUBLE);
}

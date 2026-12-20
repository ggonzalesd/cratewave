#define _GNU_SOURCE
#include <pipewire/pipewire.h>
#include <spa/param/audio/format-utils.h>
#include <errno.h>
#include <stdlib.h>
#include <string.h>

struct capture {
  struct pw_main_loop *main;
  struct pw_stream *stream;
  float *samples;
  size_t size, next, fill, pending;
};

static void process(void *userdata) {
  struct capture *tap = userdata;
  struct pw_buffer *buffer;
  while ((buffer = pw_stream_dequeue_buffer(tap->stream))) {
    const struct spa_buffer *audio = buffer->buffer;
    if (audio->n_datas > 0) {
      const struct spa_data *data = &audio->datas[0];
      if (data->data && data->chunk && data->maxsize > 0) {
        size_t offset = data->chunk->offset % data->maxsize;
        size_t bytes = SPA_MIN(data->chunk->size, data->maxsize - offset);
        const char *pcm = (const char *)data->data + offset;
        const size_t stride = 2 * sizeof(float);
        for (size_t i = 0; i + stride <= bytes; i += stride) {
          float sample[2] = {0};
          if (!(data->chunk->flags & SPA_CHUNK_FLAG_EMPTY))
            memcpy(sample, pcm + i, stride);
          memcpy(tap->samples + 2 * tap->next, sample, stride);
          tap->next = (tap->next + 1) % tap->size;
          if (tap->fill < tap->size)
            ++tap->fill;
          if (tap->pending < tap->size)
            ++tap->pending;
        }
      }
    }
    pw_stream_queue_buffer(tap->stream, buffer);
  }
}

static void state_changed(void *userdata, enum pw_stream_state old,
                          enum pw_stream_state state, const char *error) {
  (void)old;
  (void)error;
  struct capture *tap = userdata;
  if (state != PW_STREAM_STATE_STREAMING)
    tap->next = tap->fill = tap->pending = 0;
}

static const struct pw_stream_events events = {
  PW_VERSION_STREAM_EVENTS,
  .process = process,
  .state_changed = state_changed,
};

void music_capture_close(struct capture *tap) {
  if (tap->stream)
    pw_stream_destroy(tap->stream);
  if (tap->main)
    pw_main_loop_destroy(tap->main);
  free(tap->samples);
  free(tap);
}

void music_capture_init(void) {
  pw_init(NULL, NULL);
}

struct capture *music_capture_open(const char *node, uint32_t rate, size_t size) {
  struct capture *tap = calloc(1, sizeof(*tap));
  if (!tap)
    return NULL;
  tap->size = size;
  tap->samples = calloc(size, 2 * sizeof(float));
  tap->main = pw_main_loop_new(NULL);
  if (!tap->samples || !tap->main)
    goto fail;
  struct pw_properties *props = pw_properties_new(
    PW_KEY_MEDIA_TYPE, "Audio",
    PW_KEY_MEDIA_CATEGORY, "Capture",
    PW_KEY_NODE_NAME, "music-spectrum",
    PW_KEY_NODE_DESCRIPTION, "Music Spectrum",
    PW_KEY_TARGET_OBJECT, node,
    "node.dont-fallback", "true",
    "node.dont-move", "true",
    "node.linger", "true",
    NULL);
  if (!props)
    goto fail;
  tap->stream = pw_stream_new_simple(pw_main_loop_get_loop(tap->main),
                                     "Music spectrum", props, &events, tap);
  if (!tap->stream)
    goto fail;
  uint8_t storage[256];
  struct spa_pod_builder builder = SPA_POD_BUILDER_INIT(storage, sizeof(storage));
  const struct spa_pod *params[] = {
    spa_format_audio_raw_build(&builder, SPA_PARAM_EnumFormat,
      &SPA_AUDIO_INFO_RAW_INIT(.format = SPA_AUDIO_FORMAT_F32, .rate = rate,
        .channels = 2, .position = { SPA_AUDIO_CHANNEL_FL, SPA_AUDIO_CHANNEL_FR }))
  };
  if (pw_stream_connect(tap->stream, PW_DIRECTION_INPUT, PW_ID_ANY,
        PW_STREAM_FLAG_AUTOCONNECT | PW_STREAM_FLAG_MAP_BUFFERS, params, 1) < 0)
    goto fail;
  return tap;

fail:
  music_capture_close(tap);
  return NULL;
}

int music_capture_poll(struct capture *tap, float *samples, size_t hop) {
  struct pw_loop *loop = pw_main_loop_get_loop(tap->main);
  pw_loop_enter(loop);
  int result = pw_loop_iterate(loop, 25);
  pw_loop_leave(loop);
  if ((result < 0 && result != -EINTR) ||
      pw_stream_get_state(tap->stream, NULL) <= PW_STREAM_STATE_UNCONNECTED)
    return -1;
  if (tap->fill < tap->size || tap->pending < hop)
    return 0;
  size_t tail = tap->size - tap->next;
  memcpy(samples, tap->samples + 2 * tap->next, tail * 2 * sizeof(float));
  memcpy(samples + 2 * tail, tap->samples, tap->next * 2 * sizeof(float));
  tap->pending = 0;
  return 1;
}

#include <libavcodec/avcodec.h>
#include <libavformat/avformat.h>
#include <libavutil/avstring.h>
#include <libavutil/dict.h>
#include <libavutil/error.h>
#include <libavutil/log.h>
#include <libavutil/mem.h>
#include <libswresample/swresample.h>
#include <stdint.h>

#define WAVEFORM_RATE 8000
#define MAX_COVER_BYTES (16 * 1024 * 1024)

typedef struct {
  char *title;
  char *artist;
  char *album;
  char *album_artist;
  char *disc;
  char *track;
  char *date;
  uint8_t *cover;
  size_t cover_size;
  const char *format;
  const char *codec;
  int64_t duration_us;
  int sample_rate;
  int channels;
  int audio_status;
} music_media;

typedef struct {
  int16_t (*bins)[2];
  size_t count;
  uint64_t samples;
  uint64_t width;
} waveform;

void music_media_free(music_media *media) {
  av_free(media->title);
  av_free(media->artist);
  av_free(media->album);
  av_free(media->album_artist);
  av_free(media->disc);
  av_free(media->track);
  av_free(media->date);
  av_free(media->cover);
}

void music_media_error(int error, char *text, size_t size) {
  av_strerror(error, text, size);
}

static char *copy_tag(AVDictionary *format, AVDictionary *stream, const char *key) {
  const AVDictionaryEntry *entry = av_dict_get(format, key, NULL, 0);
  if (!entry) {
    entry = av_dict_get(stream, key, NULL, 0);
  }
  return entry ? av_strdup(entry->value) : NULL;
}

static AVPacket *find_cover(AVFormatContext *format) {
  AVPacket *first = NULL;
  for (unsigned int index = 0; index < format->nb_streams; index++) {
    AVStream *stream = format->streams[index];
    AVPacket *picture = &stream->attached_pic;
    if (!(stream->disposition & AV_DISPOSITION_ATTACHED_PIC) ||
        picture->size <= 0 || picture->size > MAX_COVER_BYTES) {
      continue;
    }
    const AVDictionaryEntry *kind = av_dict_get(stream->metadata, "comment", NULL, 0);
    if (kind && !av_strcasecmp(kind->value, "Cover (front)")) {
      return picture;
    }
    if (!first) {
      first = picture;
    }
  }
  return first;
}

static void add_peaks(waveform *wave, const int16_t *pcm, int count) {
  for (int i = 0; i < count; i++) {
    if (wave->samples / wave->width == wave->count) {
      for (size_t bin = 0; bin < wave->count / 2; bin++) {
        int16_t *first = wave->bins[bin * 2];
        int16_t *second = wave->bins[bin * 2 + 1];
        wave->bins[bin][0] = FFMIN(first[0], second[0]);
        wave->bins[bin][1] = FFMAX(first[1], second[1]);
      }
      for (size_t bin = wave->count / 2; bin < wave->count; bin++) {
        wave->bins[bin][0] = wave->bins[bin][1] = 0;
      }
      wave->width *= 2;
    }
    int16_t *peak = wave->bins[wave->samples / wave->width];
    peak[0] = FFMIN(peak[0], pcm[i]);
    peak[1] = FFMAX(peak[1], pcm[i]);
    wave->samples++;
  }
}

static int drain_decoder(AVCodecContext *decoder, AVFrame *frame, SwrContext **resampler,
                         waveform *wave, int16_t **pcm, unsigned int *allocated) {
  int result;
  while ((result = avcodec_receive_frame(decoder, frame)) >= 0) {
    if (!*resampler) {
      AVChannelLayout mono = AV_CHANNEL_LAYOUT_MONO;
      result = swr_alloc_set_opts2(resampler, &mono, AV_SAMPLE_FMT_S16, WAVEFORM_RATE,
                                   &frame->ch_layout, frame->format, frame->sample_rate, 0, NULL);
      if (result < 0 || (result = swr_init(*resampler)) < 0) {
        return result;
      }
    }
    int capacity = swr_get_out_samples(*resampler, frame->nb_samples);
    if (capacity <= 0 || capacity > 4 * 1024 * 1024) {
      return AVERROR(EINVAL);
    }
    av_fast_malloc(pcm, allocated, (size_t)capacity * sizeof(**pcm));
    if (!*pcm) {
      return AVERROR(ENOMEM);
    }
    uint8_t *output[] = {(uint8_t *)*pcm};
    result = swr_convert(*resampler, output, capacity,
                         (const uint8_t *const *)frame->extended_data, frame->nb_samples);
    av_frame_unref(frame);
    if (result < 0) {
      return result;
    }
    add_peaks(wave, *pcm, result);
  }
  return (result == AVERROR(EAGAIN) || result == AVERROR_EOF) ? 0 : result;
}

static void decode_audio(AVFormatContext *format, int index, const AVCodec *codec, waveform *wave) {
  AVCodecContext *decoder = avcodec_alloc_context3(codec);
  AVPacket *packet = av_packet_alloc();
  AVFrame *frame = av_frame_alloc();
  SwrContext *resampler = NULL;
  int16_t *pcm = NULL;
  unsigned int allocated = 0;
  if (!decoder || !packet || !frame ||
      avcodec_parameters_to_context(decoder, format->streams[index]->codecpar) < 0 ||
      avcodec_open2(decoder, codec, NULL) < 0) {
    goto done;
  }
  while (av_read_frame(format, packet) >= 0) {
    int result = 0;
    if (packet->stream_index == index) {
      result = avcodec_send_packet(decoder, packet);
      if (result >= 0) {
        result = drain_decoder(decoder, frame, &resampler, wave, &pcm, &allocated);
      }
    }
    av_packet_unref(packet);
    if (result < 0) {
      goto done;
    }
  }
  if (avcodec_send_packet(decoder, NULL) >= 0) {
    drain_decoder(decoder, frame, &resampler, wave, &pcm, &allocated);
  }
  if (resampler) {
    int16_t tail[2048];
    uint8_t *output[] = {(uint8_t *)tail};
    int count;
    while ((count = swr_convert(resampler, output, FF_ARRAY_ELEMS(tail), NULL, 0)) > 0) {
      add_peaks(wave, tail, count);
    }
  }

done:
  av_free(pcm);
  swr_free(&resampler);
  av_frame_free(&frame);
  av_packet_free(&packet);
  avcodec_free_context(&decoder);
}

int music_media_read(const char *path, music_media *media, int16_t (*bins)[2], size_t count) {
  if (count != 0 && (count < 2 || count % 2 != 0)) {
    return AVERROR(EINVAL);
  }
  // Decoder messages would be printed over the terminal interface.
  av_log_set_level(AV_LOG_QUIET);
  AVFormatContext *format = NULL;
  AVDictionary *options = NULL;
  av_dict_set(&options, "protocol_whitelist", "file", 0);
  int result = avformat_open_input(&format, path, NULL, &options);
  av_dict_free(&options);
  if (result < 0) {
    return result;
  }
  result = avformat_find_stream_info(format, NULL);
  if (result < 0) {
    avformat_close_input(&format);
    return result;
  }
  const AVCodec *codec = NULL;
  int audio = av_find_best_stream(format, AVMEDIA_TYPE_AUDIO, -1, -1, &codec, 0);
  AVDictionary *tags = audio >= 0 ? format->streams[audio]->metadata : NULL;
  media->title = copy_tag(format->metadata, tags, "title");
  media->artist = copy_tag(format->metadata, tags, "artist");
  media->album = copy_tag(format->metadata, tags, "album");
  media->audio_status = audio < 0 ? audio : 0;
  if (count == 0) {
    media->album_artist = copy_tag(format->metadata, tags, "album_artist");
    media->disc = copy_tag(format->metadata, tags, "disc");
    media->track = copy_tag(format->metadata, tags, "track");
    media->date = copy_tag(format->metadata, tags, "date");
    media->format = format->iformat->name;
    media->duration_us = format->duration;
    if (audio >= 0) {
      AVStream *stream = format->streams[audio];
      AVCodecParameters *parameters = stream->codecpar;
      media->codec = avcodec_get_name(parameters->codec_id);
      media->sample_rate = parameters->sample_rate;
      media->channels = parameters->ch_layout.nb_channels;
      if (stream->duration > 0) {
        media->duration_us = av_rescale_q(stream->duration, stream->time_base, AV_TIME_BASE_Q);
      }
    }
    avformat_close_input(&format);
    return 0;
  }
  AVPacket *picture = find_cover(format);
  if (picture) {
    media->cover = av_memdup(picture->data, picture->size);
    if (media->cover) {
      media->cover_size = picture->size;
    }
  }
  waveform wave = { .bins = bins, .count = count, .samples = 0, .width = 1 };
  if (audio >= 0) {
    AVStream *stream = format->streams[audio];
    int64_t duration = stream->duration > 0
      ? av_rescale_q(stream->duration, stream->time_base, (AVRational){1, WAVEFORM_RATE})
      : av_rescale_q(format->duration, AV_TIME_BASE_Q, (AVRational){1, WAVEFORM_RATE});
    if (duration > 0) {
      wave.width = 1 + (duration - 1) / count;
    }
    decode_audio(format, audio, codec, &wave);
  }
  avformat_close_input(&format);
  return wave.samples ? 1 + (wave.samples - 1) / wave.width : 0;
}

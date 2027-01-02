// Plays sound with PulseAudio's own library, and checks that holding, going on, forgetting, and the times are right.
// Built and run in a Linux system of rattle-win by tests/windows.sh. With SILENT, nobody hears it.
#include <math.h>
#include <pulse/pulseaudio.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

enum { RATE = 48000, CHANNELS = 2 };
static pa_mainloop *loop;
static pa_context *context;
static int wrong, started, dry;
static double phase;

static double now(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return t.tv_sec + t.tv_nsec / 1e9; }
static void turn(double seconds) { for (double end = now() + seconds; now() < end;) { pa_mainloop_prepare(loop, 5000); pa_mainloop_poll(loop); pa_mainloop_dispatch(loop); } }
static void check(const char *what, int is_right) { printf("%s: %s\n", what, is_right ? "fine" : "wrong"); wrong |= !is_right; }
static void near(const char *what, double is, double should) { printf("%s: %s", what, fabs(is - should) < 0.12 ? "fine\n" : ""); if (fabs(is - should) >= 0.12) { printf("wrong, %.3f in place of %.3f\n", is, should); wrong = 1; } }

// Waits for the answer, and says whether that was a yes.
static int answer;
static void said(pa_stream *s, int yes, void *data) { (void)s, (void)data; answer = yes; }
static int done(pa_operation *o) {
  if (!o) return 0;
  while (pa_operation_get_state(o) == PA_OPERATION_RUNNING) turn(0.005);
  pa_operation_unref(o);
  return answer;
}

static void write_tone(pa_stream *s, double seconds) {
  int count = seconds * RATE;
  float *samples = malloc(count * CHANNELS * 4), loud = getenv("SILENT") ? 0 : 0.5;
  for (int i = 0; i < count; i++, phase += 2 * M_PI * 500 / RATE) for (int c = 0; c < CHANNELS; c++) samples[i * CHANNELS + c] = loud * sin(phase);
  pa_stream_write(s, samples, count * CHANNELS * 4, free, 0, PA_SEEK_RELATIVE);
}

static double heard(pa_stream *s) { pa_usec_t time = 0; done(pa_stream_update_timing_info(s, said, 0)); pa_stream_get_time(s, &time); return time / 1e6; }
static void has_started(pa_stream *s, void *data) { (void)s, (void)data; started++; }
static void is_dry(pa_stream *s, void *data) { (void)s, (void)data; dry++; }
static pa_volume_t volume;
static void about(pa_context *c, const pa_sink_input_info *i, int end, void *data) { (void)c, (void)data; if (!end) volume = pa_cvolume_avg(&i->volume); answer = 1; }
static void yes(pa_context *c, int is_yes, void *data) { (void)c, (void)data; answer = is_yes; }

int main(void) {
  setvbuf(stdout, 0, _IONBF, 0);
  loop = pa_mainloop_new();
  context = pa_context_new(pa_mainloop_get_api(loop), "sound test");
  pa_context_connect(context, 0, PA_CONTEXT_NOAUTOSPAWN, 0);
  for (double end = now() + 10; pa_context_get_state(context) != PA_CONTEXT_READY && now() < end;) turn(0.01);
  check("connect", pa_context_get_state(context) == PA_CONTEXT_READY);

  pa_sample_spec form = {PA_SAMPLE_FLOAT32LE, RATE, CHANNELS};
  pa_stream *s = pa_stream_new(context, "tone", &form, 0);
  pa_stream_set_started_callback(s, has_started, 0);
  pa_stream_set_underflow_callback(s, is_dry, 0);
  pa_buffer_attr sizes = {-1, pa_usec_to_bytes(2000000, &form), pa_usec_to_bytes(100000, &form), -1, -1};
  pa_stream_connect_playback(s, 0, &sizes, PA_STREAM_START_CORKED | PA_STREAM_INTERPOLATE_TIMING | PA_STREAM_AUTO_TIMING_UPDATE, 0, 0);
  while (pa_stream_get_state(s) == PA_STREAM_CREATING) turn(0.01);
  check("make a stream", pa_stream_get_state(s) == PA_STREAM_READY);
  check("it asks for two seconds", pa_stream_writable_size(s) == sizes.tlength);

  write_tone(s, 1);
  turn(0.3);
  check("it holds at first", started == 0 && pa_stream_is_corked(s) == 1);
  done(pa_stream_cork(s, 0, said, 0));
  turn(0.5);
  check("it starts", started == 1);
  near("after half a second", heard(s), 0.5);
  done(pa_stream_cork(s, 1, said, 0));
  double held = heard(s);
  turn(0.4);
  near("it holds", heard(s), held);

  pa_cvolume half;
  pa_cvolume_set(&half, CHANNELS, PA_VOLUME_NORM / 2);
  done(pa_context_set_sink_input_volume(context, pa_stream_get_index(s), &half, yes, 0));
  done(pa_context_get_sink_input_info(context, pa_stream_get_index(s), about, 0));
  check("half as loud", volume == PA_VOLUME_NORM / 2);
  done(pa_stream_cork(s, 0, said, 0));
  write_tone(s, 0.5);
  double start = now();
  check("play to the end", done(pa_stream_drain(s, said, 0)));
  near("which takes as long as the rest", now() - start, 1.5 - held);
  check("nothing was missing", dry == 0);

  write_tone(s, 1);
  turn(0.2);
  done(pa_stream_flush(s, said, 0));
  write_tone(s, 0.3);
  start = now();
  check("play to the end again", done(pa_stream_drain(s, said, 0)));
  near("without what it was to forget", now() - start, 0.3);
  write_tone(s, 0.2);
  turn(0.6);
  check("it says that it has nothing to play", dry == 1);
  pa_stream_disconnect(s);
  turn(0.05);
  pa_context_disconnect(context);
  return wrong;
}

/* The Rust boundary is independent of the selected FFmpeg ABI. */
#include <dlfcn.h>
#include <errno.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>

typedef struct RcCodec RcCodec;
typedef struct {
    const char *codec, *util, *scale;
    int (*load)(void *, void *, void *);
    int (*open)(RcCodec **, int, int, int, int);
    void (*free)(RcCodec *);
    void (*bitrate)(RcCodec *, int);
    int (*encode)(RcCodec *, const uint8_t *, int, int, int, int, const uint8_t **, int *);
    int (*decode)(RcCodec *, const uint8_t *, int, int *, int *, int *);
    void (*copy)(RcCodec *, uint8_t *, uint8_t *, uint8_t *);
    int (*strerror)(int, char *, size_t);
    int (*has_x264)(void);
    int (*open_ex)(RcCodec **, int, const char *, int, int, int, int);
    int (*has_encoder)(int);
} RcAbi;

#define DECLARE(n, fn) extern __typeof__(*(((RcAbi *)0)->fn)) rc_ff##n##_##fn;
#define ABI(n) \
    DECLARE(n, load) DECLARE(n, open) DECLARE(n, free) DECLARE(n, bitrate) \
    DECLARE(n, encode) DECLARE(n, decode) DECLARE(n, copy) DECLARE(n, strerror) DECLARE(n, has_x264) \
    DECLARE(n, open_ex) DECLARE(n, has_encoder)
ABI(61)
ABI(60)
ABI(59)
ABI(58)

#define ENTRY(n, u, s) { \
    "libavcodec.so." #n, "libavutil.so." #u, "libswscale.so." #s, \
    rc_ff##n##_load, rc_ff##n##_open, rc_ff##n##_free, rc_ff##n##_bitrate, \
    rc_ff##n##_encode, rc_ff##n##_decode, rc_ff##n##_copy, rc_ff##n##_strerror, rc_ff##n##_has_x264, \
    rc_ff##n##_open_ex, rc_ff##n##_has_encoder \
}
static const RcAbi candidates[] = {
    ENTRY(61, 59, 8), ENTRY(60, 58, 7), ENTRY(59, 57, 6), ENTRY(58, 56, 5)
};
static const RcAbi *api;
static pthread_once_t once = PTHREAD_ONCE_INIT;

static void select_abi(void) {
    const int flags = RTLD_LAZY | RTLD_LOCAL;
    for (size_t i = 0; i < sizeof(candidates) / sizeof(candidates[0]); i++) {
        const RcAbi *a = &candidates[i];
        void *util = dlopen(a->util, flags);
        void *codec = util ? dlopen(a->codec, flags) : NULL;
        void *scale = codec ? dlopen(a->scale, flags) : NULL;
        if (scale && a->load(codec, util, scale)) {
            /* Hold the successful triplet until process exit, including across threads. */
            api = a;
            return;
        }
        if (scale) dlclose(scale);
        if (codec) dlclose(codec);
        if (util) dlclose(util);
    }
}

int rc_codec_open(RcCodec **out, int w, int h, int fps, int bps) {
    pthread_once(&once, select_abi);
    if (!api) return -ENOENT;
    return api->open(out, w, h, fps, bps);
}

int rc_codec_open_ex(RcCodec **out, int backend, const char *device, int w, int h, int fps, int bps) {
    pthread_once(&once, select_abi);
    if (!api) return -ENOENT;
    return api->open_ex(out, backend, device, w, h, fps, bps);
}

int rc_codec_has_encoder(int backend) {
    pthread_once(&once, select_abi);
    return api && api->has_encoder(backend);
}

int rc_codec_strerror(int err, char *buf, size_t len) {
    pthread_once(&once, select_abi);
    if (api) return api->strerror(err, buf, len);
    snprintf(buf, len, "no complete FFmpeg runtime (avcodec/avutil/swscale: 61/59/8, 60/58/7, 59/57/6 or 58/56/5)");
    return 0;
}

int rc_codec_has_x264(void) {
    pthread_once(&once, select_abi);
    return api && api->has_x264();
}

/* Only live codec handles reach the remaining functions. */
void rc_codec_free(RcCodec *c) {
    if (c) api->free(c);
}

void rc_codec_bitrate(RcCodec *c, int bps) {
    api->bitrate(c, bps);
}

int rc_codec_encode(RcCodec *c, const uint8_t *pixels, int w, int h, int stride,
                    int force_idr, const uint8_t **bytes, int *key) {
    return api->encode(c, pixels, w, h, stride, force_idr, bytes, key);
}

int rc_codec_decode(RcCodec *c, const uint8_t *bytes, int len, int *w, int *h, int *full) {
    return api->decode(c, bytes, len, w, h, full);
}

void rc_codec_copy(RcCodec *c, uint8_t *y, uint8_t *u, uint8_t *v) {
    api->copy(c, y, u, v);
}

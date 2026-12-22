/* Keep FFmpeg's versioned structs on the C side of the Rust boundary. */
#include <libavcodec/avcodec.h>
#include <libavutil/hwcontext.h>
#include <libavutil/imgutils.h>
#include <libavutil/opt.h>
#include <libswscale/swscale.h>

#include <dlfcn.h>
#include <limits.h>
#include <stdlib.h>
#include <string.h>

#define JOIN_(a,b) a##b
#define JOIN(a,b) JOIN_(a,b)
#define FF(name) JOIN(RC_FF_PREFIX, name)

/* Obtain every function type from the headers of this specific ABI. */
#define SYMBOLS(X) \
    X(codec, avcodec_version) \
    X(codec, avcodec_find_encoder_by_name) \
    X(codec, avcodec_find_decoder_by_name) \
    X(codec, avcodec_alloc_context3) \
    X(codec, avcodec_free_context) \
    X(codec, avcodec_open2) \
    X(codec, avcodec_send_frame) \
    X(codec, avcodec_receive_packet) \
    X(codec, avcodec_send_packet) \
    X(codec, avcodec_receive_frame) \
    X(codec, av_packet_alloc) \
    X(codec, av_packet_free) \
    X(codec, av_new_packet) \
    X(codec, av_packet_unref) \
    X(util, avutil_version) \
    X(util, av_strerror) \
    X(util, av_free) \
    X(util, av_mallocz) \
    X(util, av_opt_set) \
    X(util, av_frame_alloc) \
    X(util, av_frame_free) \
    X(util, av_frame_get_buffer) \
    X(util, av_frame_make_writable) \
    X(util, av_image_copy_plane) \
    X(scale, swscale_version) \
    X(scale, sws_getCachedContext) \
    X(scale, sws_getCoefficients) \
    X(scale, sws_setColorspaceDetails) \
    X(scale, sws_scale) \
    X(scale, sws_freeContext)

/* Optional: a decoder-only or software-only runtime remains usable. */
#define HW_SYMBOLS(X) \
    X(util, av_hwdevice_ctx_create) \
    X(util, av_hwframe_ctx_alloc) \
    X(util, av_hwframe_ctx_init) \
    X(util, av_hwframe_get_buffer) \
    X(util, av_hwframe_transfer_data) \
    X(util, av_buffer_unref) \
    X(util, av_frame_unref)

typedef struct {
    int has_hw_syms;
#define DECLARE(lib, name) __typeof__(&name) name;
    SYMBOLS(DECLARE)
    HW_SYMBOLS(DECLARE)
#undef DECLARE
} RcFfSyms;

static RcFfSyms resolved;
static const RcFfSyms *const ff = &resolved;

/* Only called by the dispatcher's pthread_once. Publish nothing on failure. */
int FF(load)(void *codec, void *util, void *scale) {
    RcFfSyms s;
#define LOOKUP(lib, name) if (!(s.name = (__typeof__(&name))dlsym(lib, #name))) return 0;
    SYMBOLS(LOOKUP)
#undef LOOKUP
    s.has_hw_syms = 1;
#define OPTIONAL(lib, name) if (!(s.name = (__typeof__(&name))dlsym(lib, #name))) s.has_hw_syms = 0;
    HW_SYMBOLS(OPTIONAL)
#undef OPTIONAL
    if ((s.avcodec_version() >> 16) != LIBAVCODEC_VERSION_MAJOR ||
        (s.avutil_version() >> 16) != LIBAVUTIL_VERSION_MAJOR ||
        (s.swscale_version() >> 16) != LIBSWSCALE_VERSION_MAJOR)
        return 0;
    /* The two dependent libraries must use this same libavutil. */
    if (dlsym(codec, "avutil_version") != (void *)s.avutil_version ||
        dlsym(scale, "avutil_version") != (void *)s.avutil_version)
        return 0;
    resolved = s;
    return 1;
}

int FF(strerror)(int err, char *buf, size_t len) {
    return ff->av_strerror(err, buf, len);
}

enum {
    RC_BACKEND_X264 = 0, RC_BACKEND_VAAPI_H264, RC_BACKEND_VAAPI_HEVC,
    RC_BACKEND_NVENC_H264, RC_BACKEND_NVENC_HEVC
};

static int is_vaapi(int backend) {
    return backend == RC_BACKEND_VAAPI_H264 || backend == RC_BACKEND_VAAPI_HEVC;
}

static const AVCodec *encoder(int backend) {
    static const char *const names[] = {
        "libx264", "h264_vaapi", "hevc_vaapi", "h264_nvenc", "hevc_nvenc"
    };
    if ((unsigned)backend >= sizeof(names) / sizeof(names[0]) ||
        (is_vaapi(backend) && !ff->has_hw_syms))
        return NULL;
    return ff->avcodec_find_encoder_by_name(names[backend]);
}

int FF(has_encoder)(int backend) {
    return encoder(backend) != NULL;
}

int FF(has_x264)(void) {
    return FF(has_encoder)(RC_BACKEND_X264);
}

typedef struct RcCodec {
    AVCodecContext *ctx;
    AVFrame *frame, *hw_frame;
    uint8_t *scratch;
    int scratch_capacity;
    AVPacket *packet;
    struct SwsContext *sws;
    int src_w, src_h; /* destination geometry and format are fixed at encoder open */
    int64_t pts;
} RcCodec;

void FF(free)(RcCodec *c) {
    if (!c) return;
    ff->sws_freeContext(c->sws);
    ff->av_packet_free(&c->packet);
    ff->av_frame_free(&c->hw_frame);
    ff->av_frame_free(&c->frame);
    free(c->scratch);
    ff->avcodec_free_context(&c->ctx);
    ff->av_free(c);
}

/* FFmpeg 6.1's libx264 reconfig_encoder reads these ABR/VBV targets on
 * the next submitted frame. They are not a guarantee of bytes delivered. */
void FF(bitrate)(RcCodec *c, int bps) {
    AVCodecContext *ctx = c->ctx;
    ctx->bit_rate = ctx->rc_max_rate = bps;
    ctx->rc_buffer_size = FFMAX(bps / 4, bps / ctx->framerate.num);
}

static int init_vaapi(RcCodec *c, const char *device) {
    AVCodecContext *ctx = c->ctx;
    AVBufferRef *dev = NULL;
    int r = ff->av_hwdevice_ctx_create(&dev, AV_HWDEVICE_TYPE_VAAPI, device, NULL, 0);
    if (r < 0) return r;
    ctx->hw_frames_ctx = ff->av_hwframe_ctx_alloc(dev);
    ff->av_buffer_unref(&dev); /* The frames context retains its own reference. */
    if (!ctx->hw_frames_ctx) return AVERROR(ENOMEM);
    AVHWFramesContext *frames = (AVHWFramesContext *)ctx->hw_frames_ctx->data;
    frames->format = AV_PIX_FMT_VAAPI;
    frames->sw_format = AV_PIX_FMT_NV12;
    frames->width = ctx->width;
    frames->height = ctx->height;
    frames->initial_pool_size = 8;
    c->hw_frame = ff->av_frame_alloc();
    if (!c->hw_frame) return AVERROR(ENOMEM);
    return ff->av_hwframe_ctx_init(ctx->hw_frames_ctx);
}

static int open_encoder(RcCodec *c, int backend, const char *device,
                        int w, int h, int fps, int bps) {
    AVCodecContext *ctx = c->ctx;
    ctx->width = w;
    ctx->height = h;
    ctx->time_base = (AVRational){1, fps};
    ctx->framerate = (AVRational){fps, 1};
    ctx->colorspace = AVCOL_SPC_BT709;
    ctx->color_primaries = AVCOL_PRI_BT709;
    ctx->color_trc = AVCOL_TRC_BT709;
    ctx->color_range = AVCOL_RANGE_MPEG;
    ctx->gop_size = 2 * fps;
    ctx->max_b_frames = 0;
    FF(bitrate)(c, bps);

    int r;
    if (backend == RC_BACKEND_X264) {
        ctx->pix_fmt = AV_PIX_FMT_YUV420P;
        if ((r = ff->av_opt_set(ctx->priv_data, "preset", "ultrafast", 0)) < 0 ||
            (r = ff->av_opt_set(ctx->priv_data, "tune", "zerolatency", 0)) < 0 ||
            (r = ff->av_opt_set(ctx->priv_data, "forced-idr", "1", 0)) < 0 ||
            (r = ff->av_opt_set(ctx->priv_data, "x264-params",
                            "annexb=1:repeat-headers=1:open-gop=0:scenecut=0", 0)) < 0)
            return r;
    } else if (is_vaapi(backend)) {
        ctx->pix_fmt = AV_PIX_FMT_VAAPI;
        r = init_vaapi(c, device);
        if (r < 0) return r;
        ff->av_opt_set(ctx->priv_data, "async_depth", "1", 0);
    } else {
        ctx->pix_fmt = AV_PIX_FMT_NV12;
        /* These low-latency options vary by FFmpeg/SDK version. */
        const char *const presets[] = {"p3", "p1", "llhp", "ll", NULL};
        for (int i = 0; presets[i]; i++)
            if (ff->av_opt_set(ctx->priv_data, "preset", presets[i], 0) >= 0) break;
        ff->av_opt_set(ctx->priv_data, "tune", "ull", 0);
        ff->av_opt_set(ctx->priv_data, "rc", "cbr", 0);
        ff->av_opt_set(ctx->priv_data, "delay", "0", 0);
        ff->av_opt_set(ctx->priv_data, "zerolatency", "1", 0);
        ff->av_opt_set(ctx->priv_data, "rc-lookahead", "0", 0);
        ff->av_opt_set(ctx->priv_data, "forced-idr", "1", 0);
    }
    c->frame->format = backend == RC_BACKEND_X264 ? AV_PIX_FMT_YUV420P : AV_PIX_FMT_NV12;
    c->frame->width = w;
    c->frame->height = h;
    return ff->av_frame_get_buffer(c->frame, 0);
}

/* Width zero selects the software decoder. On failure nothing escapes. */
static int open_codec(RcCodec **out, int backend, const char *device,
                      int w, int h, int fps, int bps) {
    const AVCodec *codec = w ? encoder(backend)
                             : ff->avcodec_find_decoder_by_name("h264");
    if (!codec) return w ? AVERROR_ENCODER_NOT_FOUND : AVERROR_DECODER_NOT_FOUND;
    int prefer_cbr = w && is_vaapi(backend);
    RcCodec *c;
retry:
    c = ff->av_mallocz(sizeof(*c));
    if (!c) return AVERROR(ENOMEM);
    c->ctx = ff->avcodec_alloc_context3(codec);
    c->frame = ff->av_frame_alloc();
    c->packet = ff->av_packet_alloc();
    int r = AVERROR(ENOMEM);
    if (!c->ctx || !c->frame || !c->packet) goto fail;
    c->ctx->flags |= AV_CODEC_FLAG_LOW_DELAY;
    c->ctx->thread_type = FF_THREAD_SLICE;
    c->ctx->max_pixels = 8192 * 4320;
    if (w) {
        r = open_encoder(c, backend, device, w, h, fps, bps);
        if (r < 0) goto fail;
    } else {
        c->ctx->err_recognition = AV_EF_EXPLODE;
    }
    int explicit_cbr = prefer_cbr && ff->av_opt_set(c->ctx->priv_data, "rc_mode", "CBR", 0) >= 0;
    r = ff->avcodec_open2(c->ctx, codec, NULL);
    if (r < 0 && explicit_cbr && r != AVERROR(ENOMEM)) {
        /* An option known to FFmpeg may still be unsupported by this VA driver. */
        FF(free)(c);
        prefer_cbr = 0;
        goto retry;
    }
    if (r < 0) goto fail;
    *out = c;
    return 0;
fail:
    FF(free)(c);
    return r;
}

int FF(open)(RcCodec **out, int w, int h, int fps, int bps) {
    return open_codec(out, RC_BACKEND_X264, NULL, w, h, fps, bps);
}

int FF(open_ex)(RcCodec **out, int backend, const char *device, int w, int h, int fps, int bps) {
    if (w <= 0 || h <= 0 || fps <= 0 || fps > INT_MAX / 2 || bps <= 0) return AVERROR(EINVAL);
    return open_codec(out, backend, device, w, h, fps, bps);
}

/* Return the first NAL header only when preceded by an Annex B start code. */
static const uint8_t *first_nal(const uint8_t *p, int size) {
    if (size >= 4 && !p[0] && !p[1]) {
        if (p[2] == 1) return p + 3;
        if (size >= 5 && !p[2] && p[3] == 1) return p + 4;
    }
    return NULL;
}

static int key_packet(RcCodec *c, const uint8_t **bytes) {
    const AVPacket *pkt = c->packet;
    const uint8_t *nal = first_nal(pkt->data, pkt->size);
    if (nal) {
        int hevc = c->ctx->codec_id == AV_CODEC_ID_HEVC;
        int type = hevc ? ((*nal >> 1) & 63) : (*nal & 31);
        if (hevc ? (type >= 32 && type <= 34) : (type == 7 || type == 8))
            return pkt->size;
    }
    int extra = c->ctx->extradata_size;
    if (extra <= 4 || !first_nal(c->ctx->extradata, extra)) return pkt->size;
    if (pkt->size > INT_MAX - extra) return AVERROR(EOVERFLOW);
    int size = extra + pkt->size;
    if (size > c->scratch_capacity) {
        uint8_t *scratch = realloc(c->scratch, size);
        if (!scratch) return AVERROR(ENOMEM);
        c->scratch = scratch;
        c->scratch_capacity = size;
    }
    memcpy(c->scratch, c->ctx->extradata, extra);
    memcpy(c->scratch + extra, pkt->data, pkt->size);
    *bytes = c->scratch;
    return size;
}

/* One complete, non-reordered access unit per input frame. The returned
 * packet is borrowed until the next encode, never owned by the caller. */
int FF(encode)(RcCodec *c, const uint8_t *pixels, int w, int h, int stride,
                    int force_idr, const uint8_t **bytes, int *key) {
    AVFrame *f = c->frame;
    int r = ff->av_frame_make_writable(f);
    if (r < 0) return r;
    if (!c->sws || c->src_w != w || c->src_h != h) {
        c->sws = ff->sws_getCachedContext(c->sws, w, h, AV_PIX_FMT_BGRA,
                                      f->width, f->height, f->format, SWS_BILINEAR | SWS_ACCURATE_RND, NULL, NULL, NULL);
        c->src_w = c->src_h = 0;
        if (!c->sws) return AVERROR(ENOMEM);
        const int *bt709 = ff->sws_getCoefficients(SWS_CS_ITU709);
        r = ff->sws_setColorspaceDetails(c->sws, bt709, 1, bt709, 0, 0, 1 << 16, 1 << 16);
        if (r < 0) return r;
        c->src_w = w;
        c->src_h = h;
    }
    const uint8_t *src[4] = {pixels};
    const int lines[4] = {stride};
    r = ff->sws_scale(c->sws, src, lines, 0, h, f->data, f->linesize);
    if (r != f->height) return r < 0 ? r : AVERROR_INVALIDDATA;
    if (c->hw_frame) {
        AVFrame *hw = c->hw_frame;
        ff->av_frame_unref(hw);
        r = ff->av_hwframe_get_buffer(c->ctx->hw_frames_ctx, hw, 0);
        if (r < 0) return r;
        r = ff->av_hwframe_transfer_data(hw, f, 0);
        if (r < 0) return r;
        f = hw;
    }
    f->pts = c->pts++;
    f->pict_type = force_idr ? AV_PICTURE_TYPE_I : AV_PICTURE_TYPE_NONE;
    r = ff->avcodec_send_frame(c->ctx, f);
    if (r < 0) return r;
    r = ff->avcodec_receive_packet(c->ctx, c->packet);
    if (r < 0) return r;
    *bytes = c->packet->data;
    *key = !!(c->packet->flags & AV_PKT_FLAG_KEY);
    return *key ? key_packet(c, bytes) : c->packet->size;
}

/* Each network packet is one Annex B access unit. av_new_packet provides
 * the input padding required by libavcodec, unlike the caller's slice. */
int FF(decode)(RcCodec *c, const uint8_t *bytes, int len, int *w, int *h, int *full) {
    int r = ff->av_new_packet(c->packet, len);
    if (r < 0) return r;
    memcpy(c->packet->data, bytes, len);
    r = ff->avcodec_send_packet(c->ctx, c->packet);
    ff->av_packet_unref(c->packet);
    if (r < 0) return r;
    AVFrame *f = c->frame;
    r = ff->avcodec_receive_frame(c->ctx, f);
    if (r == AVERROR(EAGAIN)) return 0;
    if (r < 0) return r;
    if (f->decode_error_flags || (f->flags & AV_FRAME_FLAG_CORRUPT)) return AVERROR_INVALIDDATA;
    if (f->format != AV_PIX_FMT_YUV420P && f->format != AV_PIX_FMT_YUVJ420P)
        return AVERROR(ENOSYS);
    *w = f->width;
    *h = f->height;
    *full = f->color_range == AVCOL_RANGE_JPEG || f->format == AV_PIX_FMT_YUVJ420P;
    return 1;
}

typedef struct {
    void *frame;
    void (*free_fn)(void *);
    const uint8_t *data[3];
    int linesize[3];
} RcPicture;

static void free_av_frame(void *p) {
    AVFrame *f = (AVFrame *)p;
    if (f) ff->av_frame_free(&f);
}

void FF(copy)(RcCodec *c, uint8_t *y, uint8_t *u, uint8_t *v) {
    if (!u && !v) {
        /* Zero-copy AVFrame ownership transfer into caller's RcPicture.
         * Reusing the rc_codec_copy dispatch slot preserves the C ABI. */
        RcPicture *pic = (RcPicture *)y;
        memset(pic, 0, sizeof(*pic));
        AVFrame *f = c->frame;
        if (!f || !f->data[0] || !f->data[1] || !f->data[2]) return;
        AVFrame *next = ff->av_frame_alloc();
        if (!next) return;
        c->frame = next;
        pic->frame = f;
        pic->free_fn = free_av_frame;
        for (int i = 0; i < 3; i++) {
            pic->data[i] = f->data[i];
            pic->linesize[i] = f->linesize[i];
        }
        return;
    }
    const AVFrame *f = c->frame;
    int cw = (f->width + 1) / 2, ch = (f->height + 1) / 2;
    ff->av_image_copy_plane(y, f->width, f->data[0], f->linesize[0], f->width, f->height);
    ff->av_image_copy_plane(u, cw, f->data[1], f->linesize[1], cw, ch);
    ff->av_image_copy_plane(v, cw, f->data[2], f->linesize[2], cw, ch);
}

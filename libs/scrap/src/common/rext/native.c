// FFmpeg 7.1, SDR limited-range BT.601 (matches libyuv ARGBToI444).
#include <libavcodec/avcodec.h>
#include <libavutil/hwcontext.h>
#include <libavutil/opt.h>
#include <libyuv/convert_argb.h>
#include <stdlib.h>
#include <string.h>

typedef struct {
    AVCodecContext *ctx;
    AVPacket *pkt;
    AVFrame *frame, *cpu, *planar;
    AVBufferRef *device;
    int backend;
} RevCodec;

void rev_drop(RevCodec *c) {
    if (!c) return;
    av_packet_free(&c->pkt);
    av_frame_free(&c->frame);
    av_frame_free(&c->cpu);
    av_frame_free(&c->planar);
    avcodec_free_context(&c->ctx);
    av_buffer_unref(&c->device);
    free(c);
}
static RevCodec *alloc_codec(const AVCodec *codec, int backend) {
    if (!codec) return NULL;
    RevCodec *c = calloc(1, sizeof(*c));
    if (!c) return NULL;
    c->backend = backend;
    if (!(c->ctx = avcodec_alloc_context3(codec)) || !(c->pkt = av_packet_alloc()) ||
        !(c->frame = av_frame_alloc()) || !(c->cpu = av_frame_alloc()) || !(c->planar = av_frame_alloc())) {
        rev_drop(c);
        return NULL;
    }
    c->ctx->thread_count = 1;
    c->ctx->flags |= AV_CODEC_FLAG_LOW_DELAY;
    return c;
}

static int valid(int w, int h) {
    return w >= 144 && h >= 144 && w <= 4096 && h <= 4096 &&
           w*h <= 4096*2160 && !(w&1) && !(h&1);
}

RevCodec *rev_encoder(int backend, int w, int h, int fps, int kb, int gop, int vbv) {
    if (!valid(w,h) || fps<5 || fps>144 || kb<1 || kb>200000 || vbv<1 || vbv>8) return NULL;
    const char *name = backend==1 ? "hevc_nvenc" : backend==2 ? "hevc_qsv" : "hevc_vaapi";
    RevCodec *c = alloc_codec(avcodec_find_encoder_by_name(name),backend);
    if (!c) return NULL;
    AVCodecContext *x = c->ctx;
    x->width=w; x->height=h;
    x->time_base=(AVRational){1,1000};
    x->framerate=(AVRational){fps,1};
    x->bit_rate=x->rc_max_rate=kb*1000;
    x->rc_buffer_size=vbv*kb*1000/fps;
    x->gop_size=gop;
    x->max_b_frames=0;
    x->color_range=AVCOL_RANGE_MPEG;
    x->colorspace=AVCOL_SPC_SMPTE170M;
    x->profile=AV_PROFILE_HEVC_REXT;
    x->pix_fmt=backend==1 ? AV_PIX_FMT_YUV444P : AV_PIX_FMT_VUYX;
    AVFrame *f=c->frame;
    f->format=x->pix_fmt; f->width=w; f->height=h;
    if (av_frame_get_buffer(f,32)<0) goto fail;
#define OPT(k,v) if (av_opt_set(x->priv_data,k,v,0)<0) goto fail
    if (backend==1) {
        OPT("profile","rext");
        OPT("preset","p1");
        OPT("tune","ull");
        OPT("zerolatency","1");
        OPT("delay","0");
        OPT("rc-lookahead","0");
        OPT("rc","cbr");
    } else if (backend==2) {
        OPT("preset","veryfast");
        OPT("async_depth","1");
    } else {
        if (av_hwdevice_ctx_create(&c->device,AV_HWDEVICE_TYPE_VAAPI,NULL,NULL,0)<0) goto fail;
        x->hw_frames_ctx=av_hwframe_ctx_alloc(c->device);
        if (!x->hw_frames_ctx) goto fail;
        AVHWFramesContext *pool=(AVHWFramesContext*)x->hw_frames_ctx->data;
        pool->format=x->pix_fmt=AV_PIX_FMT_VAAPI;
        pool->sw_format=AV_PIX_FMT_VUYX;
        pool->width=w;pool->height=h;
        if (av_hwframe_ctx_init(x->hw_frames_ctx)<0) goto fail;
        OPT("async_depth","1");
    }
    if (avcodec_open2(x,NULL,NULL)<0) goto fail;
    return c;
fail:
    rev_drop(c);
    return NULL;
}

int rev_encode(RevCodec *c, const uint8_t *data, size_t size, int64_t pts, int kb,
               const uint8_t **bytes, int *key) {
    AVFrame *f=c->frame;
    int w=f->width,h=f->height,n=w*h;
    if (size<(size_t)n*3 || kb<=0 || kb>200000 || av_frame_make_writable(f)<0) return -1;
    if (c->backend==1) {
        for (int i=0;i<3;i++) for (int y=0;y<h;y++)
            memcpy(f->data[i]+y*f->linesize[i],data+n*i+y*w,w);
    } else {
        for (int y=0;y<h;y++) {
            uint8_t *p=f->data[0]+y*f->linesize[0];
            for (int x=0;x<w;x++,p+=4) {
                int i=y*w+x;
                p[0]=data[i+n*2]; p[1]=data[i+n]; p[2]=data[i]; p[3]=255;
            }
        }
    }
    if (c->backend==3) {
        av_frame_unref(c->cpu);
        if (av_hwframe_get_buffer(c->ctx->hw_frames_ctx,c->cpu,0)<0 ||
            av_hwframe_transfer_data(c->cpu,f,0)<0) return -2;
        f=c->cpu;
    }
    f->pts=pts;
    c->ctx->bit_rate=c->ctx->rc_max_rate=kb*1000;
    av_packet_unref(c->pkt);
    int ret=avcodec_send_frame(c->ctx,f);
    if (ret<0) return ret;
    ret=avcodec_receive_packet(c->ctx,c->pkt);
    if (ret<0) return ret;
    // The immediate-output contract cannot associate a delayed packet
    // with the current input. Re-negotiate rather than mislabelling it.
    if (c->pkt->pts != pts) return -3;
    *bytes=c->pkt->data;
    *key=(c->pkt->flags & AV_PKT_FLAG_KEY)!=0;
    return c->pkt->size;
}

static enum AVPixelFormat hw_only(AVCodecContext *ctx,const enum AVPixelFormat *formats) {
    enum AVPixelFormat want=ctx->opaque ? AV_PIX_FMT_VAAPI : AV_PIX_FMT_CUDA;
    for (;*formats!=AV_PIX_FMT_NONE;formats++) if (*formats==want) return want;
    return AV_PIX_FMT_NONE;
}

RevCodec *rev_decoder(int backend) {
    RevCodec *c=alloc_codec(avcodec_find_decoder(AV_CODEC_ID_HEVC),backend);
    if (!c) return NULL;
    AVCodecContext *x=c->ctx;
    x->max_pixels=4096*2304;
    if (backend) {
        if (av_hwdevice_ctx_create(&x->hw_device_ctx,backend==1 ? AV_HWDEVICE_TYPE_CUDA :
                                   AV_HWDEVICE_TYPE_VAAPI,NULL,NULL,0)<0) goto fail;
        x->opaque=backend==1 ? NULL : c;
        x->get_format=hw_only;
    }
    if (avcodec_open2(x,NULL,NULL)<0) goto fail;
    return c;
fail:
    rev_drop(c);
    return NULL;
}

int rev_decode(RevCodec *c,const uint8_t *bytes,int size,int skip,int *w,int *h,const uint8_t **u) {
    if (size<=0 || size>32*1024*1024) return -1;
    av_packet_unref(c->pkt);
    if (av_new_packet(c->pkt,size)<0) return -2;
    memcpy(c->pkt->data,bytes,size);
    AVFrame *f=c->frame;
    av_frame_unref(f);
    int ret=avcodec_send_packet(c->ctx,c->pkt);
    if (ret<0) return ret;
    ret=avcodec_receive_frame(c->ctx,f);
    if (ret<0) return ret;
    *w=f->width; *h=f->height;
    if (!valid(*w,*h) || c->ctx->profile!=AV_PROFILE_HEVC_REXT) return -3;
    if (c->backend) {
        if (!f->hw_frames_ctx || f->format!=(c->backend==1?AV_PIX_FMT_CUDA:AV_PIX_FMT_VAAPI)) return -4;
        if (skip) return 0;
        AVFrame *dst=c->cpu;
        if (dst->width!=*w || dst->height!=*h) av_frame_unref(dst);
        if (av_hwframe_transfer_data(dst,f,0)<0) return -5;
        f=dst;
    }
    if (c->backend==3 && (f->format==AV_PIX_FMT_VUYX || f->format==AV_PIX_FMT_VUYA)) {
        // VA surfaces can be packed. Convert once, with no chroma subsampling.
        if (!f->data[0] || f->linesize[0]<*w*4 || f->width<*w || f->height<*h) return -6;
        AVFrame *planar=c->planar;
        if (planar->width!=*w || planar->height!=*h) {
            av_frame_unref(planar);
            planar->format=AV_PIX_FMT_YUV444P;planar->width=*w;planar->height=*h;
            if (av_frame_get_buffer(planar,32)<0) return -6;
        }
        if (!planar->data[2]) return -6;
        for (int y=0;y<*h;y++) {
            const uint8_t *p=f->data[0]+y*f->linesize[0];
            for (int x=0;x<*w;x++,p+=4) {
                planar->data[0][y*planar->linesize[0]+x]=p[2];
                planar->data[1][y*planar->linesize[1]+x]=p[1];
                planar->data[2][y*planar->linesize[2]+x]=p[0];
            }
        }
        f=planar;
    }
    if (f->format!=AV_PIX_FMT_YUV444P || f->width<*w || f->height<*h) return -6;
    for (int i=0;i<3;i++) if (!f->data[i] || f->linesize[i]<*w) return -7;
    *u=f->data[1];
    return 0;
}

int rev_rgb(RevCodec *c,uint8_t *out,size_t size,int stride,int abgr) {
    AVFrame *f=c->backend?c->cpu:c->frame;
    if (c->backend==3 && f->format!=AV_PIX_FMT_YUV444P) f=c->planar;
    int w=c->frame->width,h=c->frame->height;
    if (!valid(w,h) || stride<4*w || (size_t)stride*h>size || f->format!=AV_PIX_FMT_YUV444P) return -1;
    return (abgr?I444ToABGR:I444ToARGB)(f->data[0],f->linesize[0],f->data[1],f->linesize[1],
            f->data[2],f->linesize[2],out,stride,w,h);
}

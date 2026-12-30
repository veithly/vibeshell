// In-process AVFoundation adapter. The only source is a pre-verified,
// unlinked, read-only descriptor. Never resolve names embedded in an asset.
#import <AVFoundation/AVFoundation.h>
#import <Accelerate/Accelerate.h>
#import <MediaToolbox/MediaToolbox.h>
#import <stdatomic.h>
#import <unistd.h>
#import <fcntl.h>

static NSString *const sourceURL = @"vibeshell-private://snapshot/video.mp4";

@interface VSMovieSource : NSObject <AVAssetResourceLoaderDelegate> {
@public
    int fd;
    int64_t length;
    atomic_bool closed;
}
@end

@implementation VSMovieSource
- (void)dealloc { close(fd); }

- (BOOL)resourceLoader:(AVAssetResourceLoader *)loader
        shouldWaitForLoadingOfRequestedResource:(AVAssetResourceLoadingRequest *)request {
    if (![request.request.URL.absoluteString isEqualToString:sourceURL] ||
        atomic_load(&closed)) return NO;
    AVAssetResourceLoadingContentInformationRequest *info = request.contentInformationRequest;
    info.contentType = @"public.mpeg-4";
    info.byteRangeAccessSupported = YES;
    info.contentLength = length;
    AVAssetResourceLoadingDataRequest *data = request.dataRequest;
    if (data) {
        int64_t offset = data.currentOffset;
        if (offset < 0 || offset > length || data.requestedLength < 0) return NO;
        int64_t remaining = length - offset;
        if (!data.requestsAllDataToEndOfResource) remaining = MIN(remaining, data.requestedLength);
        uint8_t bytes[32768];
        while (remaining > 0) {
            if (request.cancelled || atomic_load(&closed)) return NO;
            ssize_t n = pread(fd, bytes, MIN(sizeof bytes, (size_t)remaining), offset);
            if (n <= 0) return NO;
            @autoreleasepool {
                [data respondWithData:[NSData dataWithBytes:bytes length:(NSUInteger)n]];
            }
            remaining -= n;
            offset += n;
        }
    }
    [request finishLoading];
    return YES;
}
@end

#ifdef VS_TEST_AUDIO
// The synthetic test observes decoded PCM at the player's own audio mix.
// Muting and zeroing are independent of the Mac's volume or output device.
@interface VSProbe : NSObject {
@public
    atomic_uint hz;
    double rate;
    UInt32 stride;
}
@end
@implementation VSProbe
@end

static void probeInit(MTAudioProcessingTapRef tap, void *client, void **state) {
    (void)tap;
    *state = (void *)CFRetain(client);
}
static void probeDone(MTAudioProcessingTapRef tap) { CFRelease(MTAudioProcessingTapGetStorage(tap)); }
static void probeFormat(MTAudioProcessingTapRef tap, CMItemCount frames,
                        const AudioStreamBasicDescription *format) {
    VSProbe *probe = (__bridge VSProbe *)MTAudioProcessingTapGetStorage(tap);
    (void)frames;
    if ((format->mFormatFlags & kAudioFormatFlagIsFloat) && format->mBitsPerChannel == 32) {
        probe->rate = format->mSampleRate;
        probe->stride = format->mBytesPerFrame / sizeof(float);
    }
}
static void probePCM(MTAudioProcessingTapRef tap, CMItemCount frames, MTAudioProcessingTapFlags flags,
                     AudioBufferList *buffers, CMItemCount *used, MTAudioProcessingTapFlags *outFlags) {
    VSProbe *probe = (__bridge VSProbe *)MTAudioProcessingTapGetStorage(tap);
    (void)flags;
    if (MTAudioProcessingTapGetSourceAudio(tap, frames, buffers, outFlags, NULL, used) != noErr) {
        *used = 0;
        return;
    }
    if (*used >= 128 && buffers->mNumberBuffers && probe->stride) {
        AudioBuffer first = buffers->mBuffers[0];
        const float *samples = first.mData;
        int last = -1, start = -1, periods = 0;
        if (first.mData && (size_t)*used <= first.mDataByteSize / sizeof(float) / probe->stride) {
            for (int i = 1; i < *used; ++i) {
                if (samples[(i-1)*probe->stride] <= .02f && samples[i*probe->stride] > .02f) {
                    if (start == -1) start = i;
                    else ++periods;
                    last = i;
                }
            }
            if (periods) atomic_store(&probe->hz, lround(periods * probe->rate / (last - start)));
        }
    }
    for (UInt32 i = 0; i < buffers->mNumberBuffers; ++i) {
        if (buffers->mBuffers[i].mData)
            memset(buffers->mBuffers[i].mData, 0, buffers->mBuffers[i].mDataByteSize);
    }
}

static BOOL installProbe(VSProbe *probe, AVAssetTrack *audio, AVPlayerItem *item) {
    MTAudioProcessingTapCallbacks callbacks = { kMTAudioProcessingTapCallbacksVersion_0,
        (__bridge void *)probe, probeInit, probeDone, probeFormat, NULL, probePCM };
    MTAudioProcessingTapRef tap = NULL;
    if (MTAudioProcessingTapCreate(NULL, &callbacks, kMTAudioProcessingTapCreationFlag_PostEffects, &tap)) return NO;
    AVMutableAudioMixInputParameters *input = [AVMutableAudioMixInputParameters audioMixInputParametersWithTrack:audio];
    input.audioTapProcessor = tap;
    CFRelease(tap);
    AVMutableAudioMix *mix = [AVMutableAudioMix audioMix];
    mix.inputParameters = @[input];
    item.audioMix = mix;
    return YES;
}
#endif

@interface VSMovie : NSObject
@property VSMovieSource *source;
@property AVURLAsset *asset;
@property AVPlayer *player;
@property AVPlayerItemVideoOutput *video;
@property (atomic) BOOL prepared;
@property (atomic) BOOL failed;
@property BOOL seeking;
@property BOOL needsSeekFrame;
@property NSUInteger seekNumber;
@property BOOL audio;
#ifdef VS_TEST_AUDIO
@property VSProbe *probe;
#endif
@end

@implementation VSMovie
// Load metadata away from the UI. The synchronous accessors below are
// used only within the async load callback (Objective-C has no Swift await).
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
- (void)prepare {
    NSArray *keys = @[@"playable", @"tracks", @"duration", @"hasProtectedContent"];
    __weak VSMovie *weak = self;
    [self.asset loadValuesAsynchronouslyForKeys:keys completionHandler:^{
        VSMovie *movie = weak;
        if (!movie) return;
        for (NSString *key in keys) {
            if ([movie.asset statusOfValueForKey:key error:NULL] != AVKeyValueStatusLoaded) {
                movie.failed = YES;
                return;
            }
        }
        movie.failed = ![movie configure];
        movie.prepared = YES;
    }];
}

- (BOOL)configure {
    double seconds = CMTimeGetSeconds(self.asset.duration);
    if (!self.asset.playable || self.asset.hasProtectedContent || !isfinite(seconds) || seconds <= 0) return NO;
    NSArray<AVAssetTrack *> *video = [self.asset tracksWithMediaType:AVMediaTypeVideo];
    NSArray<AVAssetTrack *> *audio = [self.asset tracksWithMediaType:AVMediaTypeAudio];
    if (video.count != 1 || audio.count > 1 || self.asset.tracks.count != video.count + audio.count) return NO;
    for (AVAssetTrack *track in self.asset.tracks) {
        if (!track.playable || !track.enabled || !track.formatDescriptions.count) return NO;
        for (id format in track.formatDescriptions) {
            CMFormatDescriptionRef desc = (__bridge CMFormatDescriptionRef)format;
            if (track == video.firstObject) {
                if (CMFormatDescriptionGetMediaSubType(desc) != kCMVideoCodecType_H264) return NO;
                CMVideoDimensions size = CMVideoFormatDescriptionGetDimensions(desc);
                if (size.width <= 0 || size.height <= 0 || MAX(size.width, size.height) > 4096 ||
                    MIN(size.width, size.height) > 2160) return NO;
            } else if (CMFormatDescriptionGetMediaSubType(desc) != kAudioFormatMPEG4AAC) return NO;
        }
    }
    self.audio = audio.count > 0;
    return YES;
}
#pragma clang diagnostic pop

- (BOOL)start {
    AVPlayerItem *item = [AVPlayerItem playerItemWithAsset:self.asset];
    NSDictionary *attrs = @{(NSString *)kCVPixelBufferPixelFormatTypeKey: @(kCVPixelFormatType_32BGRA)};
    self.video = [[AVPlayerItemVideoOutput alloc] initWithPixelBufferAttributes:attrs];
    [item addOutput:self.video];
    AVPlayer *player = [AVPlayer new];
    player.allowsExternalPlayback = NO;
    player.actionAtItemEnd = AVPlayerActionAtItemEndPause;
#ifdef VS_TEST_AUDIO
    if (self.probe) {
        player.muted = YES;
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
        if (self.audio && !installProbe(self.probe, [self.asset tracksWithMediaType:AVMediaTypeAudio].firstObject, item)) return NO;
#pragma clang diagnostic pop
    }
#endif
    self.player = player;
    [player replaceCurrentItemWithPlayerItem:item];
    return YES;
}
@end

void *vs_movie_open(int fd, int64_t length, bool test) {
    @autoreleasepool {
        VSMovieSource *source = [VSMovieSource new];
        source->fd = fcntl(fd, F_DUPFD_CLOEXEC, 0);
        if (source->fd < 0) return NULL;
        source->length = length;
        VSMovie *movie = [VSMovie new];
        movie.source = source;
#ifdef VS_TEST_AUDIO
        if (test) movie.probe = [VSProbe new];
#else
        if (test) return NULL;
#endif
        movie.asset = [AVURLAsset URLAssetWithURL:[NSURL URLWithString:sourceURL] options:@{
            AVURLAssetReferenceRestrictionsKey: @(AVAssetReferenceRestrictionForbidAll),
            AVURLAssetShouldSupportAliasDataReferencesKey: @NO,
            AVURLAssetAllowsCellularAccessKey: @NO,
            AVURLAssetAllowsExpensiveNetworkAccessKey: @NO,
            AVURLAssetAllowsConstrainedNetworkAccessKey: @NO,
        }];
        [movie.asset.resourceLoader setDelegate:source queue:dispatch_queue_create("vibeshell.movie", DISPATCH_QUEUE_SERIAL)];
        [movie prepare];
        return (__bridge_retained void *)movie;
    }
}

void vs_movie_close(void *ptr) {
    @autoreleasepool {
        VSMovie *movie = (__bridge_transfer VSMovie *)ptr;
        atomic_store(&movie.source->closed, true);
        [movie.player pause];
        [movie.player replaceCurrentItemWithPlayerItem:nil];
        [movie.asset cancelLoading];
    }
}

void vs_movie_play(void *ptr, bool play, bool muted) {
    @autoreleasepool {
        VSMovie *movie = (__bridge VSMovie *)ptr;
#ifdef VS_TEST_AUDIO
        if (movie.probe) muted = YES;
#endif
        movie.player.muted = muted;
        if (play) [movie.player play]; else [movie.player pause];
    }
}

void vs_movie_seek(void *ptr, double seconds) {
    @autoreleasepool {
        VSMovie *movie = (__bridge VSMovie *)ptr;
        NSUInteger number = ++movie.seekNumber;
        movie.seeking = YES;
        __weak VSMovie *weak = movie;
        [movie.player seekToTime:CMTimeMakeWithSeconds(seconds, 600)
            toleranceBefore:kCMTimeZero toleranceAfter:kCMTimeZero completionHandler:^(BOOL done) {
                if (!done) return;
                dispatch_async(dispatch_get_main_queue(), ^{
                    VSMovie *current = weak;
                    if (current.seekNumber != number) return;
                    current.seeking = NO;
                    current.needsSeekFrame = YES;
                });
            }];
    }
}

// Rust copies a single BGRA frame synchronously; neither side retains
// pointers to the other's pixels. Limit both sides of the preview to 1280.
typedef struct {
    double position, duration;
    uint32_t width, height, hz;
    bool audio, ended, seeking;
} VSStatus;

static BOOL frame(CVPixelBufferRef pixel, VSStatus *out, uint8_t *dest, size_t capacity) {
    size_t w = CVPixelBufferGetWidth(pixel), h = CVPixelBufferGetHeight(pixel);
    if (!w || !h || MAX(w,h) > 4096 || MIN(w,h) > 2160 ||
        CVPixelBufferGetPixelFormatType(pixel) != kCVPixelFormatType_32BGRA) return NO;
    size_t edge = MAX(1280, MAX(w,h));
    size_t width = MAX(1, w * 1280 / edge), height = MAX(1, h * 1280 / edge);
    if (capacity < width * height * 4 || CVPixelBufferLockBaseAddress(pixel, kCVPixelBufferLock_ReadOnly)) return NO;
    vImage_Buffer src = {CVPixelBufferGetBaseAddress(pixel), h, w, CVPixelBufferGetBytesPerRow(pixel)};
    vImage_Buffer dst = {dest, height, width, width * 4};
    vImage_Error result;
    if (width == w && height == h) result = vImageCopyBuffer(&src, &dst, 4, kvImageNoFlags);
    else result = vImageScale_ARGB8888(&src, &dst, NULL, kvImageNoFlags);
    CVPixelBufferUnlockBaseAddress(pixel, kCVPixelBufferLock_ReadOnly);
    out->width = (uint32_t)width;
    out->height = (uint32_t)height;
    return result == kvImageNoError;
}

// -1 unsupported/error, 0 preparing, 1 ready (possibly no new frame).
int vs_movie_poll(void *ptr, VSStatus *out, uint8_t *bytes, size_t capacity) {
    @autoreleasepool {
        VSMovie *movie = (__bridge VSMovie *)ptr;
        if (movie.failed) return -1;
        if (!movie.prepared) return 0;
        if (!movie.player && ![movie start]) return -1;
        AVPlayerItem *item = movie.player.currentItem;
        if (movie.player.status == AVPlayerStatusFailed || item.status == AVPlayerItemStatusFailed) return -1;
        if (item.status != AVPlayerItemStatusReadyToPlay) return 0;
        CMTime now = item.currentTime;
        double duration = CMTimeGetSeconds(item.duration);
        double position = CMTimeGetSeconds(now);
        if (!isfinite(duration) || !isfinite(position) || duration <= 0) return 0;
        out->duration = duration;
        out->position = MAX(0, MIN(position, duration));
        out->audio = movie.audio;
        out->seeking = movie.seeking;
        out->ended = !out->seeking && movie.player.rate == 0 && position >= duration - .005;
#ifdef VS_TEST_AUDIO
        if (movie.probe) out->hz = atomic_load(&movie.probe->hz);
#endif
        // A paused seek may land on an already acquired sample. Ask for
        // the frame at the new item time even if it isn't marked as new.
        if (!out->seeking && (movie.needsSeekFrame || [movie.video hasNewPixelBufferForItemTime:now])) {
            CVPixelBufferRef pixel = [movie.video copyPixelBufferForItemTime:now itemTimeForDisplay:NULL];
            if (pixel) {
                BOOL ok = frame(pixel, out, bytes, capacity);
                CVPixelBufferRelease(pixel);
                if (!ok) return -1;
                movie.needsSeekFrame = NO;
            }
        }
        return 1;
    }
}

#ifdef VS_TEST_AUDIO
// AVPlayer needs the process main queue even with an offscreen renderer.
void vs_movie_test_pump(void) {
    @autoreleasepool {
        [[NSRunLoop currentRunLoop] runUntilDate:[NSDate dateWithTimeIntervalSinceNow:.01]];
    }
}
#endif

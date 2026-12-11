// SoundProbe: an iOS 6 app that plays sound the ways games do, so checks can see what reaches the
// host's audio output. Each line it logs starts with "probe:".
// At launch it makes system sounds of its own tap.wav, tap.caf (IMA4) and tap.aif with
// AudioServicesCreateSystemSoundID, "created NAME STATUS ID", and of a file it doesn't have.
// It sets up its audio session as games do, with no media server to answer:
// "session INIT ACTIVE CATEGORY OTHER" with each call's status and other audio not playing, then
// reads the route as a phone with nothing plugged in has it: "route STATUS Speaker" and
// "route description STATUS Speaker" for the first output of the route's description.
// It asks for the completion of each of its sounds and of the predefined key click, 1104, which
// it plays at once: "finished ID MAIN", MAIN 1 when it is called on the main thread.
// It opens OpenAL with a context that asks for a 22,050 Hz mix, as SPY mouse does: "openal 1".
// It streams a tone through an AudioQueue for as long as it runs, refilling each buffer in the
// queue's callback, while its main thread never waits and keeps calling into the system, as a game
// drawing frame after frame does: "queue STATUS".
// Each touch plays the next of its system sounds and its OpenAL source: "played ID".

typedef signed char BOOL;
#define YES ((BOOL)1)
#define NO ((BOOL)0)
#define nil ((id)0)
#define NULL ((void *)0)
typedef float CGFloat;
typedef unsigned int NSUInteger;
typedef double NSTimeInterval;
typedef struct { CGFloat x, y; } CGPoint;
typedef struct { CGFloat width, height; } CGSize;
typedef struct { CGPoint origin; CGSize size; } CGRect;
typedef struct objc_class *Class;
typedef struct objc_object { Class isa; } *id;
typedef struct objc_selector *SEL;

__attribute__((objc_root_class))
@interface NSObject {
    Class isa;
}
+ (id)alloc;
- (id)init;
- (id)autorelease;
@end

@class NSDictionary, NSSet, UIEvent;
@interface NSString : NSObject
@end
@interface UIColor : NSObject
+ (UIColor *)colorWithWhite:(CGFloat)white alpha:(CGFloat)alpha;
@end
@interface UIResponder : NSObject
@end
@interface UIView : UIResponder
- (id)initWithFrame:(CGRect)frame;
- (void)setBackgroundColor:(UIColor *)color;
@end
@interface UIWindow : UIView
- (void)makeKeyAndVisible;
- (void)setRootViewController:(id)controller;
@end
@interface UIViewController : UIResponder
- (void)setView:(UIView *)view;
@end
@interface UIScreen : NSObject
+ (UIScreen *)mainScreen;
- (CGRect)bounds;
@end
@interface UIApplication : UIResponder
- (void)setStatusBarHidden:(BOOL)hidden;
@end
@interface NSTimer : NSObject
+ (NSTimer *)scheduledTimerWithTimeInterval:(NSTimeInterval)interval target:(id)target
    selector:(SEL)selector userInfo:(id)info repeats:(BOOL)repeats;
@end

extern void NSLog(NSString *format, ...);
extern int UIApplicationMain(int argc, char *argv[], NSString *principal, NSString *delegate);
extern int getpid(void);
extern int pthread_main_np(void);

typedef const void *CFTypeRef;
typedef const struct __CFString *CFStringRef;
typedef const struct __CFURL *CFURLRef;
typedef const struct __CFDictionary *CFDictionaryRef;
typedef const struct __CFArray *CFArrayRef;
typedef struct __CFBundle *CFBundleRef;
typedef double CFAbsoluteTime;
#define CFSTR(string) ((CFStringRef)__builtin___CFStringMakeConstantString("" string ""))
extern CFBundleRef CFBundleGetMainBundle(void);
extern CFURLRef CFBundleCopyResourceURL(CFBundleRef bundle, CFStringRef name, CFStringRef type, CFStringRef directory);
extern void CFRelease(CFTypeRef object);
extern const void *CFDictionaryGetValue(CFDictionaryRef dictionary, const void *key);
extern const void *CFArrayGetValueAtIndex(CFArrayRef array, long index);
extern BOOL CFStringGetCString(CFStringRef string, char *buffer, long size, unsigned int encoding);
#define UTF8 0x08000100
extern CFAbsoluteTime CFAbsoluteTimeGetCurrent(void);

typedef int OSStatus;
typedef unsigned int SystemSoundID;
extern OSStatus AudioServicesCreateSystemSoundID(CFURLRef url, SystemSoundID *sound);
extern OSStatus AudioServicesDisposeSystemSoundID(SystemSoundID sound);
extern void AudioServicesPlaySystemSound(SystemSoundID sound);
typedef void (*SystemSoundCompletion)(SystemSoundID sound, void *data);
extern OSStatus AudioServicesAddSystemSoundCompletion(SystemSoundID sound, void *runLoop, CFStringRef mode,
    SystemSoundCompletion completion, void *data);
extern OSStatus AudioSessionInitialize(void *runLoop, CFStringRef mode, void *listener, void *data);
extern OSStatus AudioSessionSetActive(BOOL active);
extern OSStatus AudioSessionSetProperty(unsigned int property, unsigned int size, const void *data);
extern OSStatus AudioSessionGetProperty(unsigned int property, unsigned int *size, void *data);

typedef struct {
    double mSampleRate;
    unsigned int mFormatID, mFormatFlags, mBytesPerPacket, mFramesPerPacket, mBytesPerFrame,
        mChannelsPerFrame, mBitsPerChannel, mReserved;
} AudioStreamBasicDescription;
typedef struct {
    unsigned int mAudioDataBytesCapacity;
    void *mAudioData;
    unsigned int mAudioDataByteSize;
    void *mUserData;
    unsigned int mPacketDescriptionCapacity;
    void *mPacketDescriptions;
    unsigned int mPacketDescriptionCount;
} AudioQueueBuffer;
typedef struct OpaqueAudioQueue *AudioQueueRef;
typedef void (*AudioQueueOutputCallback)(void *data, AudioQueueRef queue, AudioQueueBuffer *buffer);
extern OSStatus AudioQueueNewOutput(const AudioStreamBasicDescription *format, AudioQueueOutputCallback callback,
    void *data, void *runLoop, CFStringRef mode, unsigned int flags, AudioQueueRef *queue);
extern OSStatus AudioQueueAllocateBuffer(AudioQueueRef queue, unsigned int size, AudioQueueBuffer **buffer);
extern OSStatus AudioQueueEnqueueBuffer(AudioQueueRef queue, AudioQueueBuffer *buffer, unsigned int count,
    const void *descriptions);
extern OSStatus AudioQueueStart(AudioQueueRef queue, const void *time);

typedef struct ALCdevice ALCdevice;
typedef struct ALCcontext ALCcontext;
extern ALCdevice *alcOpenDevice(const char *name);
extern ALCcontext *alcCreateContext(ALCdevice *device, const int *attributes);
extern char alcMakeContextCurrent(ALCcontext *context);
extern void alGenBuffers(int count, unsigned int *buffers);
extern void alGenSources(int count, unsigned int *sources);
extern void alBufferData(unsigned int buffer, int format, const void *data, int size, int rate);
extern void alSourcei(unsigned int source, int parameter, int value);
extern void alSourcePlay(unsigned int source);
extern int alGetError(void);

#define RATE 22050
#define QUEUE_FRAMES (RATE / 10)
#define QUEUE_BUFFERS 3
#define SOUNDS 3

static SystemSoundID sounds[SOUNDS];
static unsigned int source;
static unsigned int played;
static unsigned int phase;

// A sine-like triangle wave at 441 Hz, continuing from where the last call stopped.
static void tone(short *samples, unsigned int count) {
    for (unsigned int index = 0; index < count; index++, phase++) {
        int step = (int)(phase % 50);
        samples[index] = (short)((step < 25 ? step : 50 - step) * 600 - 7500);
    }
}

static void refill(void *data, AudioQueueRef queue, AudioQueueBuffer *buffer) {
    tone(buffer->mAudioData, QUEUE_FRAMES);
    buffer->mAudioDataByteSize = QUEUE_FRAMES * 2;
    AudioQueueEnqueueBuffer(queue, buffer, 0, NULL);
}

static void finished(SystemSoundID sound, void *data) {
    NSLog(@"probe: finished %u %d", sound, pthread_main_np());
}

// The text of a CFString, or "-".
static const char *text(CFStringRef string, char *buffer) {
    return string && CFStringGetCString(string, buffer, 64, UTF8) ? buffer : "-";
}

@interface ProbeView : UIView
@end

@implementation ProbeView
- (void)touchesBegan:(NSSet *)touches withEvent:(UIEvent *)event {
    SystemSoundID sound = sounds[played++ % SOUNDS];
    AudioServicesPlaySystemSound(sound);
    alSourcePlay(source);
    NSLog(@"probe: played %u", sound);
}
@end

@interface ProbeDelegate : UIResponder {
    UIWindow *window;
}
@end

@implementation ProbeDelegate
- (BOOL)application:(UIApplication *)application didFinishLaunchingWithOptions:(NSDictionary *)options {
    [application setStatusBarHidden:YES];
    CGRect bounds = [[UIScreen mainScreen] bounds];
    window = [[UIWindow alloc] initWithFrame:bounds];
    ProbeView *view = [[[ProbeView alloc] initWithFrame:bounds] autorelease];
    [view setBackgroundColor:[UIColor colorWithWhite:0.3f alpha:1]];
    UIViewController *controller = [[UIViewController alloc] init];
    [controller setView:view];
    [window setRootViewController:controller];
    [window makeKeyAndVisible];

    OSStatus initialized = AudioSessionInitialize(NULL, NULL, NULL, NULL);
    unsigned int category = 'ambi', other = 1, size = sizeof other;
    OSStatus categorized = AudioSessionSetProperty('acat', sizeof category, &category);
    OSStatus activated = AudioSessionSetActive(YES);
    OSStatus asked = AudioSessionGetProperty('othr', &size, &other);
    NSLog(@"probe: session %d %d %d %d %u", (int)initialized, (int)activated, (int)categorized, (int)asked, other);
    char buffer[64];
    CFStringRef route = NULL;
    size = sizeof route;
    asked = AudioSessionGetProperty('rout', &size, &route);
    NSLog(@"probe: route %d %s", (int)asked, text(route, buffer));
    CFDictionaryRef description = NULL;
    size = sizeof description;
    asked = AudioSessionGetProperty('crar', &size, &description);
    CFStringRef output = NULL;
    if (description) {
        CFArrayRef outputs = CFDictionaryGetValue(description, CFSTR("RouteDetailedDescription_Outputs"));
        CFDictionaryRef port = outputs ? CFArrayGetValueAtIndex(outputs, 0) : NULL;
        output = port ? CFDictionaryGetValue(port, CFSTR("RouteDetailedDescription_PortType")) : NULL;
    }
    NSLog(@"probe: route description %d %s", (int)asked, text(output, buffer));
    if (route) {
        CFRelease(route);
    }
    if (description) {
        CFRelease(description);
    }
    AudioServicesAddSystemSoundCompletion(1104, NULL, NULL, finished, NULL);
    AudioServicesPlaySystemSound(1104);

    CFStringRef types[SOUNDS + 1] = { CFSTR("wav"), CFSTR("caf"), CFSTR("aif"), CFSTR("mp4") };
    const char *names[SOUNDS + 1] = { "tap.wav", "tap.caf", "tap.aif", "missing.mp4" };
    for (int index = 0; index <= SOUNDS; index++) {
        CFURLRef url = CFBundleCopyResourceURL(CFBundleGetMainBundle(), index < SOUNDS ? CFSTR("tap") : CFSTR("missing"),
            types[index], NULL);
        SystemSoundID sound = 0;
        OSStatus status = AudioServicesCreateSystemSoundID(url, &sound);
        NSLog(@"probe: created %s %d %u", names[index], (int)status, sound);
        if (index < SOUNDS) {
            sounds[index] = sound;
            AudioServicesAddSystemSoundCompletion(sound, NULL, NULL, finished, NULL);
        }
        if (url) {
            CFRelease(url);
        }
    }
    // Made and thrown away: its ID isn't reused.
    SystemSoundID unused = 0;
    CFURLRef url = CFBundleCopyResourceURL(CFBundleGetMainBundle(), CFSTR("tap"), CFSTR("wav"), NULL);
    AudioServicesCreateSystemSoundID(url, &unused);
    CFRelease(url);
    AudioServicesDisposeSystemSoundID(unused);

    int attributes[] = { 0x1007 /* ALC_FREQUENCY */, RATE, 0 };
    ALCcontext *context = alcCreateContext(alcOpenDevice(NULL), attributes);
    NSLog(@"probe: openal %d", context != NULL);
    if (context) {
        static short samples[RATE / 5];
        tone(samples, RATE / 5);
        unsigned int buffer;
        alcMakeContextCurrent(context);
        alGenBuffers(1, &buffer);
        alBufferData(buffer, 0x1101 /* AL_FORMAT_MONO16 */, samples, sizeof samples, RATE);
        alGenSources(1, &source);
        alSourcei(source, 0x1009 /* AL_BUFFER */, (int)buffer);
        NSLog(@"probe: openal error %d", alGetError());
    }

    AudioStreamBasicDescription format = {
        RATE, 'lpcm', 0x4 | 0x8 /* signed, packed */, 2, 1, 2, 1, 16, 0,
    };
    AudioQueueRef queue = NULL;
    OSStatus status = AudioQueueNewOutput(&format, refill, NULL, NULL, NULL, 0, &queue);
    for (int index = 0; status == 0 && index < QUEUE_BUFFERS; index++) {
        AudioQueueBuffer *buffer = NULL;
        status = AudioQueueAllocateBuffer(queue, QUEUE_FRAMES * 2, &buffer);
        if (status == 0) {
            refill(NULL, queue, buffer);
        }
    }
    if (status == 0) {
        status = AudioQueueStart(queue, NULL);
    }
    NSLog(@"probe: queue %d", (int)status);
    [NSTimer scheduledTimerWithTimeInterval:1.0 / 30 target:self selector:@selector(work)
        userInfo:nil repeats:YES];
    NSLog(@"probe: ready");
    return YES;
}

// Half a second of work that calls into the system, again each time the timer fires: the main
// thread is always busy, as a game's drawing keeps it.
- (void)work {
    CFAbsoluteTime end = CFAbsoluteTimeGetCurrent() + 0.5;
    while (CFAbsoluteTimeGetCurrent() < end) {
        for (int call = 0; call < 50; call++) {
            getpid();
        }
    }
}
@end

int main(int argc, char *argv[]) {
    return UIApplicationMain(argc, argv, nil, @"ProbeDelegate");
}

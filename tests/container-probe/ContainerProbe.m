// ContainerProbe: an iOS 6 app that counts its launches in NSUserDefaults and, at each launch,
// writes "launch N", NSHomeDirectory() and NSTemporaryDirectory() on three lines to probe.txt in
// the Documents and Caches folders NSSearchPathForDirectoriesInDomains gives it and in its
// temporary folder. A check reads them on the host to see where the app's data went.

typedef signed char BOOL;
#define YES ((BOOL)1)
#define nil ((id)0)
typedef float CGFloat;
typedef unsigned int NSUInteger;
typedef int NSInteger;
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

@class NSDictionary;
@interface NSString : NSObject
+ (id)stringWithFormat:(NSString *)format, ...;
- (NSString *)stringByAppendingPathComponent:(NSString *)component;
- (BOOL)writeToFile:(NSString *)path atomically:(BOOL)atomically encoding:(NSUInteger)encoding error:(id *)error;
@end
@interface NSArray : NSObject
- (NSUInteger)count;
- (id)objectAtIndex:(NSUInteger)index;
@end
@interface NSUserDefaults : NSObject
+ (NSUserDefaults *)standardUserDefaults;
- (NSInteger)integerForKey:(NSString *)key;
- (void)setInteger:(NSInteger)value forKey:(NSString *)key;
- (BOOL)synchronize;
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

extern void NSLog(NSString *format, ...);
extern NSString *NSHomeDirectory(void);
extern NSString *NSTemporaryDirectory(void);
extern NSArray *NSSearchPathForDirectoriesInDomains(NSUInteger directory, NSUInteger domains, BOOL expand);
extern int UIApplicationMain(int argc, char *argv[], NSString *principal, NSString *delegate);

enum { NSDocumentDirectory = 9, NSCachesDirectory = 13, NSUserDomainMask = 1, NSUTF8StringEncoding = 4 };

@interface ProbeDelegate : UIResponder {
    UIWindow *window;
}
@end

@implementation ProbeDelegate
- (void)write:(NSString *)text into:(NSString *)folder {
    NSString *path = [folder stringByAppendingPathComponent:@"probe.txt"];
    BOOL written = [text writeToFile:path atomically:YES encoding:NSUTF8StringEncoding error:0];
    NSLog(@"probe: %@ %@", written ? @"wrote" : @"could not write", path);
}

- (NSString *)folder:(NSUInteger)directory {
    NSArray *folders = NSSearchPathForDirectoriesInDomains(directory, NSUserDomainMask, YES);
    return [folders count] ? [folders objectAtIndex:0] : NSHomeDirectory();
}

- (BOOL)application:(UIApplication *)application didFinishLaunchingWithOptions:(NSDictionary *)options {
    [application setStatusBarHidden:YES];
    CGRect bounds = [[UIScreen mainScreen] bounds];
    window = [[UIWindow alloc] initWithFrame:bounds];
    UIView *view = [[[UIView alloc] initWithFrame:bounds] autorelease];
    [view setBackgroundColor:[UIColor colorWithWhite:0.2f alpha:1]];
    UIViewController *controller = [[UIViewController alloc] init];
    [controller setView:view];
    [window setRootViewController:controller];
    [window makeKeyAndVisible];

    NSUserDefaults *defaults = [NSUserDefaults standardUserDefaults];
    NSInteger launches = [defaults integerForKey:@"launches"] + 1;
    [defaults setInteger:launches forKey:@"launches"];
    [defaults synchronize];
    NSString *report = [NSString stringWithFormat:@"launch %d\n%@\n%@\n", (int)launches,
        NSHomeDirectory(), NSTemporaryDirectory()];
    [self write:report into:[self folder:NSDocumentDirectory]];
    [self write:report into:[self folder:NSCachesDirectory]];
    [self write:report into:NSTemporaryDirectory()];
    NSLog(@"probe: launch %d in %@", (int)launches, NSHomeDirectory());
    return YES;
}
@end

int main(int argc, char *argv[]) {
    return UIApplicationMain(argc, argv, nil, @"ProbeDelegate");
}

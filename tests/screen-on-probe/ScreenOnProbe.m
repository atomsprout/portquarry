// ScreenOnProbe: an iOS 6 app that turns off UIApplication's idle timer at launch, as games do,
// and shows green. Each tap turns the idle timer on or off again; the screen is grey while it is
// on. A check reads whether the host keeps its screen on.

typedef signed char BOOL;
#define YES ((BOOL)1)
#define NO ((BOOL)0)
#define nil ((id)0)
typedef float CGFloat;
typedef struct { CGFloat x, y; } CGPoint;
typedef struct { CGFloat width, height; } CGSize;
typedef struct { CGPoint origin; CGSize size; } CGRect;
typedef struct objc_class *Class;
typedef struct objc_object { Class isa; } *id;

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
+ (UIColor *)colorWithRed:(CGFloat)red green:(CGFloat)green blue:(CGFloat)blue alpha:(CGFloat)alpha;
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
+ (UIApplication *)sharedApplication;
- (void)setStatusBarHidden:(BOOL)hidden;
- (BOOL)isIdleTimerDisabled;
- (void)setIdleTimerDisabled:(BOOL)disabled;
@end

extern void NSLog(NSString *format, ...);
extern int UIApplicationMain(int argc, char *argv[], NSString *principal, NSString *delegate);

@interface ProbeView : UIView
- (void)show:(BOOL)disabled;
@end

@implementation ProbeView
- (void)show:(BOOL)disabled {
    [self setBackgroundColor:disabled ? [UIColor colorWithRed:0.1f green:0.8f blue:0.2f alpha:1]
                                      : [UIColor colorWithWhite:0.3f alpha:1]];
}

- (void)touchesBegan:(NSSet *)touches withEvent:(UIEvent *)event {
    UIApplication *application = [UIApplication sharedApplication];
    BOOL disabled = ![application isIdleTimerDisabled];
    [application setIdleTimerDisabled:disabled];
    [self show:disabled];
    NSLog(@"probe: idle timer %@", disabled ? @"off" : @"on");
}
@end

@interface ProbeDelegate : UIResponder {
    UIWindow *window;
}
@end

@implementation ProbeDelegate
- (BOOL)application:(UIApplication *)application didFinishLaunchingWithOptions:(NSDictionary *)options {
    [application setStatusBarHidden:YES];
    [application setIdleTimerDisabled:YES];
    CGRect bounds = [[UIScreen mainScreen] bounds];
    window = [[UIWindow alloc] initWithFrame:bounds];
    ProbeView *view = [[[ProbeView alloc] initWithFrame:bounds] autorelease];
    [view show:YES];
    UIViewController *controller = [[UIViewController alloc] init];
    [controller setView:view];
    [window setRootViewController:controller];
    [window makeKeyAndVisible];
    NSLog(@"probe: idle timer off");
    return YES;
}
@end

int main(int argc, char *argv[]) {
    return UIApplicationMain(argc, argv, nil, @"ProbeDelegate");
}

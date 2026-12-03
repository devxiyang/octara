// Windowed Octara timing driver. Build and run as described in README.md.
#import <AppKit/AppKit.h>
#import <QuartzCore/QuartzCore.h>

static void sendKey(NSWindow *window, NSString *key, unsigned short code, const char *stage) {
    fprintf(stdout, "{\"event\":\"probe_%s\",\"time_s\":%.9f}\n", stage, CACurrentMediaTime());
    NSEvent *event = [NSEvent keyEventWithType:NSEventTypeKeyDown location:NSZeroPoint
        modifierFlags:NSEventModifierFlagControl timestamp:NSProcessInfo.processInfo.systemUptime
        windowNumber:window.windowNumber context:nil characters:key charactersIgnoringModifiers:key
        isARepeat:NO keyCode:code];
    [window sendEvent:event];
}

static void after(double seconds, dispatch_block_t block) {
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(seconds * NSEC_PER_SEC)), dispatch_get_main_queue(), block);
}

static void drive(NSWindow *window) {
    NSScreen *screen = window.screen;
    CGFloat scale = window.backingScaleFactor;
    NSRect rect = NSMakeRect(NSMinX(screen.visibleFrame) + 60, NSMinY(screen.visibleFrame) + 60,
                             2560 / scale, 1600 / scale);
    [window setContentSize:rect.size];
    rect.size = window.frame.size;
    [window setFrame:rect display:YES animate:NO];
    [window makeKeyAndOrderFront:nil];
    fprintf(stdout, "{\"event\":\"probe_display\",\"hz\":%ld,\"width\":%.0f,\"height\":%.0f}\n",
            (long)screen.maximumFramesPerSecond, window.contentView.bounds.size.width * scale,
            window.contentView.bounds.size.height * scale);

    after(0.7, ^{ sendKey(window, @"t", 17, "open"); });
    after(1.4, ^{ sendKey(window, @"t", 17, "close"); });
    after(2.1, ^{ sendKey(window, @"s", 1, "transition"); });
    after(4.7, ^{
        fprintf(stdout, "{\"event\":\"probe_resize_start\",\"time_s\":%.9f}\n", CACurrentMediaTime());
        __block unsigned count = 0;
        NSTimer *timer = [NSTimer timerWithTimeInterval:1.0 / 240 repeats:YES block:^(NSTimer *tick) {
            NSRect next = rect;
            next.size.width += 2 * (count % 51);
            next.size.height += count % 37;
            [window setFrame:next display:YES animate:NO];
            if (++count == 121) {
                [tick invalidate];
                fprintf(stdout, "{\"event\":\"probe_resize_end\",\"time_s\":%.9f,\"updates\":%u}\n", CACurrentMediaTime(), count);
                after(0.7, ^{ [NSApp terminate:nil]; });
            }
        }];
        [NSRunLoop.mainRunLoop addTimer:timer forMode:NSRunLoopCommonModes];
    });
}

static void awaitWindow(unsigned tries) {
    for (NSWindow *window in NSApp.windows) {
        if (window.isVisible && [NSStringFromClass(window.class) hasPrefix:@"Octara"]) {
            drive(window);
            return;
        }
    }
    if (tries == 0) {
        fputs("No visible Octara window for the presentation probe\n", stderr);
        exit(EXIT_FAILURE);
    }
    after(0.025, ^{ awaitWindow(tries - 1); });
}

__attribute__((constructor)) static void installProbe(void) {
    setvbuf(stdout, NULL, _IOLBF, 0);
    dispatch_async(dispatch_get_main_queue(), ^{ awaitWindow(200); });
}

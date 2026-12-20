#import <Cocoa/Cocoa.h>
#include <QWindow>

extern "C" void acuConfigureMacOSWindow(QWindow *window, bool clickThrough, bool focusable) {
    if (!window)
        return;
    NSView *view = reinterpret_cast<NSView *>(window->winId());
    if (!view)
        return;
    NSWindow *nsWin = [view window];
    if (!nsWin)
        return;

    [nsWin setLevel:NSStatusWindowLevel];
    [nsWin setOpaque:NO];
    [nsWin setBackgroundColor:[NSColor clearColor]];
    [nsWin setHasShadow:NO];
    [nsWin setSharingType:NSWindowSharingNone];
    [nsWin setIgnoresMouseEvents:(clickThrough ? YES : NO)];
    [nsWin setCollectionBehavior:(NSWindowCollectionBehaviorCanJoinAllSpaces |
                                  NSWindowCollectionBehaviorFullScreenAuxiliary |
                                  NSWindowCollectionBehaviorStationary)];
    if (!focusable) {
        [nsWin resignKeyWindow];
    }
}

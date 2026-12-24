#import <Cocoa/Cocoa.h>
#import <signal.h>

@interface Player : NSObject <NSApplicationDelegate>
@property (strong) NSTask *task;
@property (strong) NSPipe *commands;
@property (strong) NSWindow *splash;
@property BOOL closing;
@end

@implementation Player
- (void)send:(NSString *)message {
    if (!self.task.running) return;
    [self.commands.fileHandleForWriting writeData:[message dataUsingEncoding:NSUTF8StringEncoding] error:nil];
}
- (BOOL)applicationShouldHandleReopen:(NSApplication *)app hasVisibleWindows:(BOOL)visible {
    [self send:@"SHOW\n"];
    return YES;
}
- (void)portable:(id)sender {
    NSURL *file=[NSBundle.mainBundle URLForResource:@"MPX Portable" withExtension:@"html"];
    if (file) [NSWorkspace.sharedWorkspace openURL:file];
}
- (void)showLog:(id)sender {
    NSString *file=[NSHomeDirectory() stringByAppendingPathComponent:@"Library/Logs/MPX/player.log"];
    [NSWorkspace.sharedWorkspace openURL:[NSURL fileURLWithPath:file]];
}
- (void)failed {
    if (self.closing) return;
    [self.splash orderOut:nil];
    NSAlert *alert=[NSAlert new];
    alert.messageText=@"MPX couldn’t start the library player";
    alert.informativeText=@"Close any other MPX window using the same profile. Check the local player runtime, or open a music folder with MPX Portable.";
    [alert addButtonWithTitle:@"Open Portable"];
    [alert addButtonWithTitle:@"Close"];
    if ([alert runModal]==NSAlertFirstButtonReturn) [self portable:nil];
    [NSApp terminate:nil];
}
- (void)applicationDidFinishLaunching:(NSNotification *)notification {
    NSMenu *bar=[NSMenu new];
    NSMenuItem *root=[[NSMenuItem alloc] initWithTitle:@"MPX" action:nil keyEquivalent:@""];
    [bar addItem:root];
    NSMenu *menu=[[NSMenu alloc] initWithTitle:@"MPX"];
    [menu addItemWithTitle:@"About MPX" action:@selector(orderFrontStandardAboutPanel:) keyEquivalent:@""];
    [menu addItem:NSMenuItem.separatorItem];
    [menu addItemWithTitle:@"Open Portable" action:@selector(portable:) keyEquivalent:@"o"].target=self;
    [menu addItemWithTitle:@"Show Player Log" action:@selector(showLog:) keyEquivalent:@"l"].target=self;
    [menu addItem:NSMenuItem.separatorItem];
    [menu addItemWithTitle:@"Quit MPX" action:@selector(terminate:) keyEquivalent:@"q"];
    root.submenu=menu;
    NSApp.mainMenu=bar;
    NSWindow *window=[[NSWindow alloc] initWithContentRect:NSMakeRect(0,0,360,160)
        styleMask:NSWindowStyleMaskTitled|NSWindowStyleMaskFullSizeContentView
        backing:NSBackingStoreBuffered defer:NO];
    self.splash=window;
    window.title=@"MPX";
    window.titleVisibility=NSWindowTitleHidden;
    window.titlebarAppearsTransparent=YES;
    NSImageView *art=[[NSImageView alloc] initWithFrame:NSMakeRect(18,26,108,108)];
    art.image=NSApp.applicationIconImage;
    art.imageScaling=NSImageScaleProportionallyUpOrDown;
    [window.contentView addSubview:art];
    NSTextField *title=[NSTextField labelWithString:@"MPX"];
    title.font=[NSFont systemFontOfSize:32 weight:NSFontWeightBold];
    title.frame=NSMakeRect(134,80,200,42);
    [window.contentView addSubview:title];
    NSTextField *subtitle=[NSTextField labelWithString:@"Opening your library…"];
    subtitle.frame=NSMakeRect(135,56,210,20);
    [window.contentView addSubview:subtitle];
    [window center]; [window makeKeyAndOrderFront:nil];
    [NSApp activateIgnoringOtherApps:YES];
    NSURL *resources=NSBundle.mainBundle.resourceURL;
    NSData *data=[NSData dataWithContentsOfURL:[resources URLByAppendingPathComponent:@"configuration.json"]];
    NSDictionary *config=data?[NSJSONSerialization JSONObjectWithData:data options:0 error:nil]:nil;
    if (![config[@"node"] isAbsolutePath]) { [self failed];return; }
    self.commands=[NSPipe pipe];
    NSPipe *output=[NSPipe pipe];
    NSTask *task=[NSTask new];
    self.task=task;
    task.currentDirectoryURL=resources;
    task.executableURL=[NSURL fileURLWithPath:config[@"node"]];
    task.arguments=@[@"desktop.cjs"];
    task.environment=@{@"HOME":NSHomeDirectory(),@"TMPDIR":NSTemporaryDirectory(),
                       @"PATH":@"/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin",
                       @"NODE_PATH":config[@"modules"],@"LANG":@"en_US.UTF-8",
                       @"PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD":@"1"};
    task.standardInput=self.commands;
    task.standardOutput=output;
    task.standardError=NSFileHandle.fileHandleWithNullDevice;
    output.fileHandleForReading.readabilityHandler=^(NSFileHandle *h) {
        NSData *line=h.availableData;
        if (!line.length) { h.readabilityHandler=nil;return; }
        dispatch_async(dispatch_get_main_queue(),^{ [window orderOut:nil]; });
    };
    __weak Player *weakSelf=self;
    task.terminationHandler=^(NSTask *t) {
        dispatch_async(dispatch_get_main_queue(),^{
            if (weakSelf.closing) [NSApp replyToApplicationShouldTerminate:YES];
            else if (t.terminationStatus) [weakSelf failed];
            else [NSApp terminate:nil];
        });
    };
    if (![task launchAndReturnError:nil]) [self failed];
}
- (NSApplicationTerminateReply)applicationShouldTerminate:(NSApplication *)sender {
    if (self.task.running && !self.closing) {
        self.closing=YES;
        [self send:@"QUIT\n"];
        return NSTerminateLater;
    }
    return NSTerminateNow;
}
@end
int main(void) { @autoreleasepool {
    signal(SIGPIPE,SIG_IGN);
    NSApplication *app=NSApplication.sharedApplication;
    [app setActivationPolicy:NSApplicationActivationPolicyRegular];
    Player *player=[Player new];
    app.delegate=player;
    [app run];
    (void)player;
} return 0; }

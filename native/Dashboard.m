#import "Localization.h"
#import <AppKit/AppKit.h>
#include <stdbool.h>
#import "ToolInspector.h"
#import "ToolSearch.h"
#import "ServerEditor.h"

typedef void (*HubAction)(void *, const char *);
static NSDictionary *Decode(const char *text) {
    NSData *data = [NSData dataWithBytes:text length:strlen(text)];
    id object = [NSJSONSerialization JSONObjectWithData:data options:0 error:nil];
    return [object isKindOfClass:NSDictionary.class] ? object : nil;
}

@interface HubSwitch : NSSwitch
@property(copy) NSDictionary *command;
@end
@implementation HubSwitch
@end

@interface HubButton : NSButton
@property(copy) NSDictionary *command;
@end
@implementation HubButton
@end

@interface FlippedView : NSView
@end
@implementation FlippedView
- (BOOL)isFlipped { return YES; }
@end

static NSString *ServerListTitle(NSArray<NSDictionary *> *servers) {
    NSUInteger connected = 0;
    for (NSDictionary *server in servers) {
        if ([server[@"status"] isEqual:@"Connected"]) connected++;
    }
    return [NSString stringWithFormat:HubText(@"Servers · %lu/%lu connected"),
        (unsigned long)connected, (unsigned long)servers.count];
}

static NSString *ToolCount(NSDictionary *server) {
    if (![server[@"status"] isEqual:@"Connected"]) return nil;
    NSArray *tools = server[@"tools"];
    NSUInteger enabled = 0;
    for (NSDictionary *tool in tools) {
        if ([tool[@"enabled"] boolValue]) enabled++;
    }
    return [NSString stringWithFormat:@"%lu/%lu", (unsigned long)enabled, (unsigned long)tools.count];
}

static NSString *ServerStatusLine(NSDictionary *server) {
    NSString *status = HubMessage(server[@"status"] ?: @"Unknown");
    NSString *count = ToolCount(server);
    return count ? [NSString stringWithFormat:HubText(@"%@ · %@ tools enabled"), status, count] : status;
}

static NSString *LastChecked(NSString *timestamp) {
    static NSISO8601DateFormatter *parser;
    static dispatch_once_t once;
    dispatch_once(&once, ^{ parser = [NSISO8601DateFormatter new]; });
    NSDate *date = [parser dateFromString:timestamp];
    return date ? [NSDateFormatter localizedStringFromDate:date dateStyle:NSDateFormatterMediumStyle timeStyle:NSDateFormatterMediumStyle] : timestamp;
}

static NSImage *StatusImage(NSString *status) {
    NSImageName icon = NSImageNameStatusUnavailable;
    if ([status isEqual:@"Connected"]) icon = NSImageNameStatusAvailable;
    else if ([status isEqual:@"Connecting"]) icon = NSImageNameStatusPartiallyAvailable;
    else if ([status isEqual:@"Disabled"] || !status) icon = NSImageNameStatusNone;
    return [NSImage imageNamed:icon];
}

static NSTextField *Label(NSString *text, BOOL secondary) {
    NSTextField *label = [NSTextField wrappingLabelWithString:text ?: @""];
    label.textColor = secondary ? NSColor.secondaryLabelColor : NSColor.labelColor;
    label.font = [NSFont systemFontOfSize:secondary ? NSFont.smallSystemFontSize : NSFont.systemFontSize];
    [label setContentCompressionResistancePriority:NSLayoutPriorityDefaultLow forOrientation:NSLayoutConstraintOrientationHorizontal];
    return label;
}

static NSStackView *Stack(NSUserInterfaceLayoutOrientation orientation, CGFloat spacing) {
    NSStackView *view = [NSStackView new];
    view.orientation = orientation;
    view.alignment = orientation == NSUserInterfaceLayoutOrientationVertical ? NSLayoutAttributeLeading : NSLayoutAttributeCenterY;
    view.spacing = spacing;
    view.detachesHiddenViews = NO;
    return view;
}

static void AddWide(NSStackView *stack, NSView *child) {
    [stack addArrangedSubview:child];
    [child.widthAnchor constraintEqualToAnchor:stack.widthAnchor
        constant:-(stack.edgeInsets.left + stack.edgeInsets.right)].active = YES;
}

static NSView *Row(NSString *title, NSString *subtitle, NSView *control) {
    NSStackView *row = Stack(NSUserInterfaceLayoutOrientationHorizontal, 14);
    row.distribution = NSStackViewDistributionFill;
    NSStackView *labels = Stack(NSUserInterfaceLayoutOrientationVertical, 3);
    AddWide(labels, Label(title, NO));
    if (subtitle.length) AddWide(labels, Label(subtitle, YES));
    [row addArrangedSubview:labels];
    if (control) {
        [control setContentHuggingPriority:NSLayoutPriorityRequired forOrientation:NSLayoutConstraintOrientationHorizontal];
        [control setContentCompressionResistancePriority:NSLayoutPriorityRequired forOrientation:NSLayoutConstraintOrientationHorizontal];
        [row addArrangedSubview:control];
        [control.trailingAnchor constraintEqualToAnchor:row.trailingAnchor].active = YES;
    }
    [row.heightAnchor constraintGreaterThanOrEqualToConstant:30].active = YES;
    return row;
}

static NSBox *Group(NSArray<NSView *> *rows) {
    NSBox *box = [NSBox new];
    box.boxType = NSBoxCustom;
    box.titlePosition = NSNoTitle;
    box.fillColor = NSColor.controlBackgroundColor;
    box.borderColor = NSColor.separatorColor;
    box.borderWidth = 0.5;
    box.cornerRadius = 10;
    box.contentViewMargins = NSZeroSize;
    NSStackView *group = Stack(NSUserInterfaceLayoutOrientationVertical, 8);
    group.edgeInsets = NSEdgeInsetsMake(10, 14, 10, 14);
    for (NSView *row in rows) {
        if (group.arrangedSubviews.count) {
            NSBox *line = [NSBox new];
            line.boxType = NSBoxSeparator;
            AddWide(group, line);
        }
        AddWide(group, row);
    }
    NSView *container = box.contentView;
    group.translatesAutoresizingMaskIntoConstraints = NO;
    [container addSubview:group];
    [NSLayoutConstraint activateConstraints:@[
        [group.leadingAnchor constraintEqualToAnchor:container.leadingAnchor],
        [group.trailingAnchor constraintEqualToAnchor:container.trailingAnchor],
        [group.topAnchor constraintEqualToAnchor:container.topAnchor],
        [group.bottomAnchor constraintEqualToAnchor:container.bottomAnchor]
    ]];
    return box;
}

@interface HubDesktop : NSObject <NSApplicationDelegate, NSTableViewDelegate, NSTableViewDataSource, NSToolbarDelegate>
@property BOOL background, login, cliInstalled, updatingSidebar;
@property(copy) NSString *cliPath;
@property void *context;
@property HubAction action;
@property(copy) NSDictionary *settings, *snapshot;
@property(copy) NSString *page, *notice;
@property(copy) NSString *discoveryRequest, *reviewingClient;
@property(copy) NSDictionary *discoverySource, *switchUndo;
@property(copy) NSString *previewCandidateID;
@property BOOL discoveryFailed;
@property(copy) NSArray<NSDictionary *> *navigation, *harnesses;
@property(copy) NSDictionary<NSString *,NSString *> *harnessConnections;
@property(strong) NSWindow *window;
@property(strong) ToolInspector *inspector;
@property(strong) ToolSearch *toolSearch;
@property(strong) ServerEditor *serverEditor;
@property(strong) NSStatusItem *statusItem;
@property(strong) NSMenu *statusMenu;
@property(strong) NSMapTable<NSDictionary *, NSSwitch *> *switches;
@property(strong) NSTableView *sidebar;
@property(strong) NSScrollView *scroll;
@property(strong) NSStackView *detail;
@end

@implementation HubDesktop
- (void)applicationDidFinishLaunching:(NSNotification *)note {
    [self installStatusItem];
    [NSApp setActivationPolicy:self.background ? NSApplicationActivationPolicyAccessory : NSApplicationActivationPolicyRegular];
    NSMenu *bar = [NSMenu new];
    NSMenuItem *appItem = [bar addItemWithTitle:@"MCP Hub" action:nil keyEquivalent:@""];
    NSMenu *appMenu = [[NSMenu alloc] initWithTitle:@"MCP Hub"];
    [appMenu addItemWithTitle:HubText(@"About MCP Hub") action:@selector(orderFrontStandardAboutPanel:) keyEquivalent:@""];
    [appMenu addItem:NSMenuItem.separatorItem];
    [appMenu addItemWithTitle:HubText(@"Hide MCP Hub") action:@selector(hide:) keyEquivalent:@"h"];
    NSMenuItem *background = [appMenu addItemWithTitle:HubText(@"Keep Running in Menu Bar") action:@selector(moveToMenuBar:) keyEquivalent:@"q"];
    background.target = self;
    appItem.submenu = appMenu;
    NSMenuItem *editItem = [bar addItemWithTitle:HubText(@"Edit") action:nil keyEquivalent:@""];
    NSMenu *editMenu = [[NSMenu alloc] initWithTitle:HubText(@"Edit")];
    [editMenu addItemWithTitle:HubText(@"Undo") action:@selector(undo:) keyEquivalent:@"z"];
    [editMenu addItemWithTitle:HubText(@"Redo") action:@selector(redo:) keyEquivalent:@"Z"];
    [editMenu addItem:NSMenuItem.separatorItem];
    [editMenu addItemWithTitle:HubText(@"Cut") action:@selector(cut:) keyEquivalent:@"x"];
    [editMenu addItemWithTitle:HubText(@"Paste") action:@selector(paste:) keyEquivalent:@"v"];
    [editMenu addItemWithTitle:HubText(@"Copy") action:@selector(copy:) keyEquivalent:@"c"];
    [editMenu addItemWithTitle:HubText(@"Select All") action:@selector(selectAll:) keyEquivalent:@"a"];
    [editMenu addItem:NSMenuItem.separatorItem];
    [editMenu addItemWithTitle:HubText(@"Find Tool") action:@selector(findTool:) keyEquivalent:@"f"].target = self;
    editItem.submenu = editMenu;
    NSMenuItem *windowItem = [bar addItemWithTitle:HubText(@"Window") action:nil keyEquivalent:@""];
    NSMenu *windows = [[NSMenu alloc] initWithTitle:HubText(@"Window")];
    [windows addItemWithTitle:HubText(@"Minimize") action:@selector(performMiniaturize:) keyEquivalent:@"m"];
    [windows addItemWithTitle:HubText(@"Close") action:@selector(performClose:) keyEquivalent:@"w"];
    windowItem.submenu = windows;
    NSApp.mainMenu = bar;
    NSApp.windowsMenu = windows;
    if (!self.background) [self showWindow];
}

- (void)installStatusItem {
    self.statusItem = [NSStatusBar.systemStatusBar statusItemWithLength:NSSquareStatusItemLength];
    NSStatusBarButton *button = self.statusItem.button;
    NSImage *icon = [NSImage imageWithSystemSymbolName:@"arrow.triangle.branch" accessibilityDescription:@"MCP Hub"];
    if (icon) {
        icon.template = YES;
        button.image = icon;
    } else {
        button.title = @"H";
    }
    button.toolTip = HubText(@"MCP Hub — click to open, right-click for options");
    [button setAccessibilityLabel:@"MCP Hub"];
    button.target = self;
    button.action = @selector(statusItemClicked:);
    [button sendActionOn:NSEventMaskLeftMouseUp | NSEventMaskRightMouseUp];
    self.statusMenu = [[NSMenu alloc] initWithTitle:@"MCP Hub"];
    [self updateStatusMenu];
}
- (void)updateStatusMenu {
    NSMenu *menu = self.statusMenu;
    [menu removeAllItems];
    NSArray *servers = self.snapshot[@"servers"];
    if (servers) [menu addItemWithTitle:ServerListTitle(servers) action:nil keyEquivalent:@""];
    for (NSDictionary *server in servers) {
        NSString *name = server[@"name"], *status = server[@"status"];
        NSMenuItem *item = [menu addItemWithTitle:[NSString stringWithFormat:@"%@ — %@", name, ServerStatusLine(server)]
            action:@selector(openServerFromMenu:) keyEquivalent:@""];
        item.target = self;
        item.image = StatusImage(status);
        item.representedObject = name;
    }
    if (menu.numberOfItems == 0) {
        [menu addItemWithTitle:self.snapshot ? HubText(@"No registered servers") : HubText(@"Waiting for gateway…") action:nil keyEquivalent:@""];
    }
    [menu addItem:NSMenuItem.separatorItem];
    [self.statusMenu addItemWithTitle:HubText(@"Open MCP Hub") action:@selector(openFromMenu:) keyEquivalent:@""].target = self;
    [self.statusMenu addItem:NSMenuItem.separatorItem];
    [self.statusMenu addItemWithTitle:HubText(@"Quit MCP Hub") action:@selector(terminate:) keyEquivalent:@""].target = NSApp;
}
- (void)statusItemClicked:(NSStatusBarButton *)button {
    NSEvent *event = NSApp.currentEvent;
    if (event.type == NSEventTypeRightMouseUp || (event.modifierFlags & NSEventModifierFlagControl)) {
        [self updateStatusMenu];
        [self.statusMenu popUpMenuPositioningItem:nil atLocation:NSMakePoint(0, NSMinY(button.bounds)) inView:button];
    } else {
        [self showWindow];
    }
}
- (void)openServerFromMenu:(NSMenuItem *)sender {
    [self showWindow];
    [self navigate:[@"server/" stringByAppendingString:sender.representedObject]];
}
- (void)openFromMenu:(id)sender { [self showWindow]; }
- (void)moveToMenuBar:(id)sender {
    [NSApp hide:nil];
    [NSApp setActivationPolicy:NSApplicationActivationPolicyAccessory];
}

- (BOOL)applicationShouldHandleReopen:(NSApplication *)app hasVisibleWindows:(BOOL)visible {
    [self showWindow];
    return YES;
}
- (BOOL)applicationShouldTerminateAfterLastWindowClosed:(NSApplication *)app { return NO; }

- (void)showWindow {
    if (self.snapshot && !self.snapshot[@"servers"]) [self send:@{@"op":@"startGateway"}];
    [NSApp setActivationPolicy:NSApplicationActivationPolicyRegular];
    [NSApp unhideWithoutActivation];
    if (!self.window) [self makeWindow];
    if (self.window.miniaturized) [self.window deminiaturize:nil];
    [self.window makeKeyAndOrderFront:nil];
    [NSApp activateIgnoringOtherApps:YES];
}

- (void)makeWindow {
    NSSplitViewController *split = [NSSplitViewController new];
    self.sidebar = [NSTableView new];
    self.sidebar.style = NSTableViewStyleSourceList;
    self.sidebar.headerView = nil;
    self.sidebar.allowsEmptySelection = NO;
    self.sidebar.rowSizeStyle = NSTableViewRowSizeStyleMedium;
    self.sidebar.delegate = self;
    self.sidebar.dataSource = self;
    NSTableColumn *column = [[NSTableColumn alloc] initWithIdentifier:@"navigation"];
    column.resizingMask = NSTableColumnAutoresizingMask;
    [self.sidebar addTableColumn:column];
    NSScrollView *navScroll = [NSScrollView new];
    navScroll.drawsBackground = NO;
    navScroll.hasVerticalScroller = YES;
    navScroll.documentView = self.sidebar;
    NSViewController *navController = [NSViewController new];
    navController.view = navScroll;
    NSSplitViewItem *sidebar = [NSSplitViewItem sidebarWithViewController:navController];
    sidebar.minimumThickness = 195;
    sidebar.maximumThickness = 300;
    sidebar.preferredThicknessFraction = 0.27;
    [split addSplitViewItem:sidebar];

    self.scroll = [NSScrollView new];
    self.scroll.hasVerticalScroller = YES;
    self.scroll.drawsBackground = NO;
    FlippedView *document = [FlippedView new];
    document.translatesAutoresizingMaskIntoConstraints = NO;
    self.scroll.documentView = document;
    self.detail = Stack(NSUserInterfaceLayoutOrientationVertical, 12);
    self.detail.translatesAutoresizingMaskIntoConstraints = NO;
    self.detail.edgeInsets = NSEdgeInsetsMake(16, 22, 24, 22);
    [document addSubview:self.detail];
    NSClipView *clip = self.scroll.contentView;
    [NSLayoutConstraint activateConstraints:@[
        [document.leadingAnchor constraintEqualToAnchor:clip.leadingAnchor],
        [document.trailingAnchor constraintEqualToAnchor:clip.trailingAnchor],
        [document.topAnchor constraintEqualToAnchor:clip.topAnchor],
        [self.detail.leadingAnchor constraintEqualToAnchor:document.leadingAnchor],
        [self.detail.trailingAnchor constraintEqualToAnchor:document.trailingAnchor],
        [self.detail.topAnchor constraintEqualToAnchor:document.topAnchor],
        [self.detail.bottomAnchor constraintEqualToAnchor:document.bottomAnchor]
    ]];
    NSViewController *content = [NSViewController new];
    NSView *contentView = [NSView new];
    content.view = contentView;
    __weak HubDesktop *owner = self;
    self.toolSearch = [[ToolSearch alloc] initWithOpen:^(NSString *server, NSString *tool, BOOL testCall) {
        [owner inspectToolNamed:tool server:server testCall:testCall];
    }];
    for (NSView *pane in @[self.scroll,self.toolSearch]) {
        pane.translatesAutoresizingMaskIntoConstraints = NO;
        [contentView addSubview:pane];
        [NSLayoutConstraint activateConstraints:@[
            [pane.leadingAnchor constraintEqualToAnchor:contentView.leadingAnchor],
            [pane.trailingAnchor constraintEqualToAnchor:contentView.trailingAnchor],
            [pane.topAnchor constraintEqualToAnchor:contentView.topAnchor],
            [pane.bottomAnchor constraintEqualToAnchor:contentView.bottomAnchor]
        ]];
    }
    [split addSplitViewItem:[NSSplitViewItem splitViewItemWithViewController:content]];
    self.window = [NSWindow windowWithContentViewController:split];
    self.window.styleMask |= NSWindowStyleMaskFullSizeContentView | NSWindowStyleMaskResizable |
        NSWindowStyleMaskMiniaturizable | NSWindowStyleMaskClosable;
    self.window.releasedWhenClosed = NO;
    self.window.minSize = NSMakeSize(610, 395);
    [self.window setContentSize:NSMakeSize(830, 540)];
    [split.splitView setPosition:225 ofDividerAtIndex:0];
    self.window.initialFirstResponder = self.sidebar;
    self.window.toolbarStyle = NSWindowToolbarStyleUnified;
    NSToolbar *toolbar = [[NSToolbar alloc] initWithIdentifier:@"HubToolbar"];
    toolbar.delegate = self;
    toolbar.displayMode = NSToolbarDisplayModeIconOnly;
    self.window.toolbar = toolbar;
    [self.window center];
    [self.window setFrameAutosaveName:@"HubMainWindow"];
    [self updateNavigation];
    [self renderDetail];
}

- (NSArray *)toolbarAllowedItemIdentifiers:(NSToolbar *)toolbar {
    return @[NSToolbarToggleSidebarItemIdentifier, NSToolbarSidebarTrackingSeparatorItemIdentifier];
}
- (NSArray *)toolbarDefaultItemIdentifiers:(NSToolbar *)toolbar {
    return [self toolbarAllowedItemIdentifiers:toolbar];
}

- (void)updateNavigation {
    NSMutableArray *items = [NSMutableArray arrayWithObjects:
        @{@"id":@"general", @"title":HubText(@"General"), @"icon":@"gearshape"},
        @{@"id":@"harnesses", @"title":HubText(@"Harnesses"), @"icon":@"puzzlepiece.extension"},
        @{@"id":@"toolSearch", @"title":HubText(@"Find Tool"), @"icon":@"magnifyingglass"},
        @{@"id":@"add", @"title":HubText(@"Add Server…"), @"icon":@"plus.circle"},
        @{@"id":@"import", @"title":HubText(@"Import Servers"), @"icon":@"square.and.arrow.down"}, nil];
    NSArray *servers = self.snapshot[@"servers"];
    if (servers) [items addObject:@{@"title":ServerListTitle(servers)}];
    for (NSDictionary *s in servers) {
        [items addObject:@{@"id":[@"server/" stringByAppendingString:s[@"name"]],
            @"title":s[@"name"], @"status":s[@"status"] ?: @"Unknown", @"subtitle":ServerStatusLine(s)}];
    }
    self.updatingSidebar = YES;
    if (![self.navigation isEqual:items]) {
        self.navigation = items;
        [self.sidebar reloadData];
    }
    NSUInteger index = [items indexOfObjectPassingTest:^BOOL(NSDictionary *item, __unused NSUInteger i, __unused BOOL *stop) {
        return [item[@"id"] isEqual:self.page];
    }];
    if (index == NSNotFound) { index = 0; self.page = items[index][@"id"]; }
    if (self.sidebar.selectedRow != (NSInteger)index)
        [self.sidebar selectRowIndexes:[NSIndexSet indexSetWithIndex:index] byExtendingSelection:NO];
    self.updatingSidebar = NO;
}
- (NSInteger)numberOfRowsInTableView:(NSTableView *)table { return self.navigation.count; }
- (CGFloat)tableView:(NSTableView *)table heightOfRow:(NSInteger)row {
    return self.navigation[row][@"status"] ? 41 : table.effectiveRowSizeStyle == NSTableViewRowSizeStyleSmall ? 22 : 28;
}
- (BOOL)tableView:(NSTableView *)table isGroupRow:(NSInteger)row { return !self.navigation[row][@"id"]; }
- (BOOL)tableView:(NSTableView *)table shouldSelectRow:(NSInteger)row { return self.navigation[row][@"id"] != nil; }
- (NSView *)tableView:(NSTableView *)table viewForTableColumn:(NSTableColumn *)column row:(NSInteger)row {
    NSDictionary *item = self.navigation[row];
    NSTableCellView *cell = [NSTableCellView new];
    NSTextField *name = [NSTextField labelWithString:item[@"title"]];
    name.lineBreakMode = NSLineBreakByTruncatingTail;
    name.translatesAutoresizingMaskIntoConstraints = NO;
    [cell addSubview:name];
    cell.textField = name;
    NSString *status = item[@"status"];
    if (item[@"icon"] || status) {
        NSImage *image = status ? StatusImage(status) : [NSImage imageWithSystemSymbolName:item[@"icon"] accessibilityDescription:nil];
        NSImageView *icon = [NSImageView imageViewWithImage:image];
        icon.translatesAutoresizingMaskIntoConstraints = NO;
        [cell addSubview:icon];
        cell.imageView = icon;
        [NSLayoutConstraint activateConstraints:@[
            [icon.leadingAnchor constraintEqualToAnchor:cell.leadingAnchor constant:3],
            [icon.centerYAnchor constraintEqualToAnchor:cell.centerYAnchor],
            [icon.widthAnchor constraintEqualToConstant:19],
            [name.leadingAnchor constraintEqualToAnchor:icon.trailingAnchor constant:7]
        ]];
    } else {
        name.font = [NSFont boldSystemFontOfSize:NSFont.smallSystemFontSize];
        name.textColor = NSColor.secondaryLabelColor;
        [name.leadingAnchor constraintEqualToAnchor:cell.leadingAnchor constant:3].active = YES;
    }
    if (status) {
        NSTextField *state = [NSTextField labelWithString:item[@"subtitle"]];
        state.font = [NSFont systemFontOfSize:NSFont.smallSystemFontSize];
        state.textColor = NSColor.secondaryLabelColor;
        state.lineBreakMode = NSLineBreakByTruncatingTail;
        state.translatesAutoresizingMaskIntoConstraints = NO;
        [cell addSubview:state];
        [NSLayoutConstraint activateConstraints:@[
            [name.centerYAnchor constraintEqualToAnchor:cell.centerYAnchor constant:-7],
            [state.topAnchor constraintEqualToAnchor:name.bottomAnchor constant:1],
            [state.leadingAnchor constraintEqualToAnchor:name.leadingAnchor],
            [state.trailingAnchor constraintLessThanOrEqualToAnchor:cell.trailingAnchor]
        ]];
    } else [name.centerYAnchor constraintEqualToAnchor:cell.centerYAnchor].active = YES;
    [name.trailingAnchor constraintLessThanOrEqualToAnchor:cell.trailingAnchor].active = YES;
    cell.toolTip = status ? [NSString stringWithFormat:@"%@ — %@", item[@"title"], item[@"subtitle"]] : item[@"title"];
    return cell;
}
- (void)tableViewSelectionDidChange:(NSNotification *)note {
    NSInteger row = self.sidebar.selectedRow;
    if (self.updatingSidebar || row < 0 || row >= (NSInteger)self.navigation.count) return;
    NSString *page = self.navigation[row][@"id"];
    if (!page || [page isEqual:self.page]) return;
    if ([page isEqual:@"add"]) {
        [self updateNavigation];
        [self openServerEditor:nil];
    } else [self navigate:page];
}
- (void)findTool:(id)sender {
    if (self.window.attachedSheet) return;
    [self showWindow];
    [self navigate:@"toolSearch"];
}
- (void)navigate:(NSString *)page {
    self.page = page;
    self.notice = nil;
    if ([page isEqual:@"import"]) {
        self.reviewingClient = nil;
        [self discoverSource:@{}];
    }
    if ([page isEqual:@"harnesses"]) self.harnesses = nil;
    [self updateNavigation];
    [self renderDetail];
    [self.scroll.documentView scrollPoint:NSZeroPoint];
    if ([page isEqual:@"toolSearch"]) [self.toolSearch focusSearch];
    if ([page isEqual:@"harnesses"]) [self send:@{@"op":@"checkClients"}];

}

- (void)send:(NSDictionary *)command {
    NSData *data = [NSJSONSerialization dataWithJSONObject:command options:0 error:nil];
    NSString *text = [[NSString alloc] initWithData:data encoding:NSUTF8StringEncoding];
    if (text) self.action(self.context, text.UTF8String);
}
- (void)invoke:(HubButton *)sender { [self send:sender.command]; }
- (void)toggle:(HubSwitch *)sender {
    NSMutableDictionary *cmd = sender.command.mutableCopy;
    cmd[@"enabled"] = sender.state == NSControlStateValueOn ? @YES : @NO;
    [self send:cmd];
}
- (NSButton *)button:(NSString *)label command:(NSDictionary *)command {
    HubButton *button = [HubButton buttonWithTitle:label target:self action:@selector(invoke:)];
    button.command = command;
    return button;
}
- (NSSwitch *)control:(NSString *)label enabled:(BOOL)enabled command:(NSDictionary *)command {
    HubSwitch *toggle = [HubSwitch new];
    toggle.target = self;
    toggle.action = @selector(toggle:);
    toggle.state = enabled ? NSControlStateValueOn : NSControlStateValueOff;
    toggle.command = command;
    [self.switches setObject:toggle forKey:command];
    [toggle setAccessibilityLabel:label];
    return toggle;
}

- (void)apply:(NSDictionary *)event {
    if (event[@"importPreview"]) {
        NSDictionary *preview = event[@"importPreview"];
        if (![self.page isEqual:@"import"] || ![preview[@"id"] isEqual:self.previewCandidateID] || self.window.attachedSheet) return;
        self.previewCandidateID = nil;
        for (NSDictionary *candidate in self.snapshot[@"candidates"]) {
            if ([candidate[@"id"] isEqual:preview[@"id"]]) {
                NSMutableDictionary *data = candidate.mutableCopy;
                [data addEntriesFromDictionary:preview];
                [self displayImportReview:data];
                return;
            }
        }
        return;
    }
    if (event[@"discoveryFinished"]) {
        if ([event[@"discoveryFinished"] isEqual:self.discoveryRequest]) {
            self.discoveryRequest = nil;
            self.discoveryFailed = [event[@"discoveryFailed"] boolValue];
            if ([self.page isEqual:@"import"]) [self renderDetail];
        }
        return;
    }
    if (event[@"switchUndo"]) {
        self.switchUndo = [event[@"switchUndo"] isKindOfClass:NSDictionary.class] ? event[@"switchUndo"] : nil;
        if (!self.switchUndo && [self.page isEqual:@"import"]) [self discoverSource:self.discoverySource ?: @{}];
    }
    if ([event[@"stopped"] boolValue]) { self.switchUndo = nil; self.discoveryRequest = nil; }
    if (event[@"addServer"]) {
        NSString *error = [event[@"error"] isKindOfClass:NSString.class] ? event[@"error"] : nil;
        [self.serverEditor finishedWithError:error];
        if (!error) [self navigate:[@"server/" stringByAppendingString:event[@"addServer"]]];
        return;
    }
    if ([event[@"stopped"] boolValue]) [self.serverEditor finishedWithError:HubText(@"Gateway stopped.")];
    if (event[@"toolCall"]) { [self.inspector receive:event]; return; }
    if (event[@"openUrl"]) {
        NSURL *url = [NSURL URLWithString:event[@"openUrl"]];
        if (url) [NSWorkspace.sharedWorkspace openURL:url];
        return;
    }
    if (event[@"harnesses"] || event[@"harnessConnections"]) {
        if (event[@"harnessConnections"]) self.harnessConnections = event[@"harnessConnections"];
        if (event[@"harnesses"]) self.harnesses = event[@"harnesses"];
        if ([self.page isEqual:@"harnesses"]) [self renderDetail];
        return;
    }
    if ([event[@"stopped"] boolValue]) { self.harnesses = nil; self.harnessConnections = nil; }
    if (event[@"servers"] && [self.snapshot isEqual:event]) return;
    if (event[@"servers"]) {
        if ([self.notice isEqual:@"Gateway stopped."]) self.notice = nil;
        self.snapshot = event;
    }
    if ([event[@"stopped"] boolValue]) self.snapshot = @{};
    if (event[@"notice"]) self.notice = [event[@"switchUndo"] isKindOfClass:NSDictionary.class] ? nil : event[@"notice"];
    if (event[@"importedAs"]) self.notice = [NSString stringWithFormat:HubText(@"Imported %@ into MCP Hub."),event[@"importedAs"]];
    if (event[@"cliInstalled"]) {
        self.cliInstalled = [event[@"cliInstalled"] boolValue];
        self.cliPath = [event[@"cliPath"] isKindOfClass:NSString.class] ? event[@"cliPath"] : nil;
        self.notice = [event[@"cliError"] isKindOfClass:NSString.class] ? event[@"cliError"] : nil;
    }
    if (event[@"login"]) self.login = [event[@"login"] boolValue];
    if (!self.window) return;
    if ([event[@"stopped"] boolValue]) [self.inspector gatewayStopped];
    else if (event[@"servers"] && self.inspector)
        [self.inspector updateTool:[self toolNamed:self.inspector.toolName server:self.inspector.serverName]];
    [self updateNavigation];
    [self renderDetail];
}
- (NSPopUpButton *)healthIntervalPicker {
    NSPopUpButton *picker = [NSPopUpButton new];
    NSArray *labels = @[HubText(@"Manual only"), HubText(@"5 minutes"), HubText(@"15 minutes"), HubText(@"1 hour"), HubText(@"3 hours"), HubText(@"1 day")];
    NSArray *minutes = @[@0, @5, @15, @60, @180, @1440];
    for (NSUInteger i = 0; i < labels.count; i++) {
        [picker addItemWithTitle:labels[i]];
        picker.lastItem.tag = [minutes[i] integerValue];
    }
    [picker selectItemWithTag:[self.snapshot[@"healthCheckIntervalMinutes"] ?: @5 integerValue]];
    [picker setAccessibilityLabel:HubText(@"Server health checks")];
    picker.target = self;
    picker.action = @selector(changeHealthInterval:);
    return picker;
}
- (void)changeHealthInterval:(NSPopUpButton *)sender {
    [self send:@{@"op":@"setHealthInterval", @"minutes":@(sender.selectedTag)}];
}
- (void)section:(NSString *)title {
    NSTextField *label = Label(title, NO);
    label.font = [NSFont boldSystemFontOfSize:NSFont.systemFontSize];
    AddWide(self.detail, label);
}
- (void)renderDetail {
    BOOL finding = [self.page isEqual:@"toolSearch"];
    self.scroll.hidden = finding;
    self.toolSearch.hidden = !finding;
    if (finding) {
        self.window.title = HubText(@"Find Tool");
        [self.toolSearch updateServers:self.snapshot[@"servers"]];
        return;
    }
    id focused = self.window.firstResponder;
    NSDictionary *focusedSwitch = [focused isKindOfClass:HubSwitch.class] ? [(HubSwitch *)focused command] : nil;
    self.switches = [NSMapTable strongToWeakObjectsMapTable];
    for (NSView *view in self.detail.arrangedSubviews.copy) [view removeFromSuperview];
    for (NSString *message in @[self.notice ?: @"", self.snapshot[@"error"] ?: @""]) {
        if (message.length) AddWide(self.detail, Label(HubMessage(message), YES));
    }
    if ([self.page isEqual:@"general"]) {
        self.window.title = HubText(@"General");
        [self section:@"MCP Hub"];
        NSButton *installCLI = [self button:HubText(self.cliInstalled ? @"CLI installed" : @"Install CLI")
            command:@{@"op":@"installCLI"}];
        installCLI.enabled = !self.cliInstalled;
        NSString *cliDetail = self.cliInstalled
            ? HubText(@"~/.local/bin/mh · If your shell cannot find it, add ~/.local/bin to PATH.")
            : HubText(@"Run mh, mh tui or mh app from Terminal.");
        if (self.cliInstalled && self.cliPath.length && ![self.cliPath.stringByAbbreviatingWithTildeInPath isEqual:@"~/.local/bin/mh"]) cliDetail = self.cliPath.stringByAbbreviatingWithTildeInPath;
        AddWide(self.detail, Group(@[
            Row(HubText(@"Start at login"), HubText(@"Run the gateway when you sign in to your Mac."),
                [self control:HubText(@"Start at login") enabled:self.login command:@{@"op":@"login"}]),
            Row(HubText(@"Server health checks"), HubText(@"Check now is always available for enabled servers."), [self healthIntervalPicker]),
            Row(HubText(@"Command-line tool"), cliDetail, installCLI),
            Row(HubText(@"Agent configuration"), HubText(@"Connect an agent to this hub."),
                [NSButton buttonWithTitle:HubText(@"Copy agent config") target:self action:@selector(copyAgent:)]),
            Row(HubText(@"Server configuration"), HubText(@"Open config.json in TextEdit."),
                [NSButton buttonWithTitle:HubText(@"Edit config…") target:self action:@selector(editConfig:)])
        ]));
    } else if ([self.page isEqual:@"harnesses"]) {
        [self showHarnesses];
    } else if ([self.page isEqual:@"import"]) {
        [self showImport];
    } else if ([self.page hasPrefix:@"server/"]) {
        NSString *name = [self.page substringFromIndex:7];
        for (NSDictionary *server in self.snapshot[@"servers"]) {
            if ([server[@"name"] isEqual:name]) { [self showServer:server]; break; }
        }
    }
    if (focusedSwitch) {
        NSSwitch *replacement = [self.switches objectForKey:focusedSwitch];
        if (replacement) [self.window makeFirstResponder:replacement];
    }
}

- (void)discoverSource:(NSDictionary *)source {
    self.previewCandidateID = nil;
    self.discoverySource = source;
    self.discoveryRequest = NSUUID.UUID.UUIDString;
    self.discoveryFailed = NO;
    if ([self.page isEqual:@"import"]) [self renderDetail];
    NSMutableDictionary *command = source.mutableCopy;
    command[@"op"] = @"discover";
    command[@"requestId"] = self.discoveryRequest;
    [self send:command];
}
- (void)allSources:(id)sender { [self navigate:@"import"]; }
- (void)retryDiscovery:(id)sender { [self discoverSource:self.discoverySource ?: @{}]; }
- (void)showImport {
    self.window.title = HubText(@"Import Servers");
    if (self.switchUndo) {
        NSString *title = [NSString stringWithFormat:HubText(@"Switched %@ in %@"), self.switchUndo[@"name"],self.switchUndo[@"client"]];
        NSStackView *actions = Stack(NSUserInterfaceLayoutOrientationVertical,4);
        actions.alignment = NSLayoutAttributeTrailing;
        [actions addArrangedSubview:[self button:HubText(@"Undo switch") command:@{@"op":@"undoSwitch",@"id":self.switchUndo[@"id"]}]];
        if (self.switchUndo[@"backup"]) {
            HubButton *backup = [HubButton buttonWithTitle:HubText(@"Show backup") target:self action:@selector(revealHarness:)];
            backup.command = @{@"path":self.switchUndo[@"backup"]}; [actions addArrangedSubview:backup];
        }
        AddWide(self.detail,Group(@[Row(title,HubText(@"Reopen the client to apply. Undo restores the direct connection and keeps the server in MCP Hub."),actions)]));
    }
    if (self.reviewingClient) {
        NSString *title = [NSString stringWithFormat:HubText(@"Reviewing %@ connections"),self.reviewingClient];
        AddWide(self.detail, Group(@[Row(title,[self.discoverySource[@"path"] stringByAbbreviatingWithTildeInPath],
            [NSButton buttonWithTitle:HubText(@"All sources") target:self action:@selector(allSources:)])]));
    } else {
        AddWide(self.detail, Group(@[
            Row(HubText(@"Configuration file"), HubText(@"Choose a JSON, JSONC or TOML file."),
                [NSButton buttonWithTitle:HubText(@"Choose file…") target:self action:@selector(chooseFile:)]),
            Row(HubText(@"Server card or catalog"), HubText(@"Use a URL from the clipboard."),
                [NSButton buttonWithTitle:HubText(@"Paste card URL") target:self action:@selector(pasteCard:)])]));
    }
    if (self.discoveryRequest) {
        AddWide(self.detail, Label(HubText(@"Looking for servers…"),YES)); return;
    }
    if (self.discoveryFailed) {
        AddWide(self.detail, Row(HubText(@"Could not read this source."),nil,
            [NSButton buttonWithTitle:HubText(@"Try again") target:self action:@selector(retryDiscovery:)])); return;
    }
    NSArray *found = self.snapshot[@"candidates"];
    [self section:[NSString stringWithFormat:HubText(@"Discovered servers (%lu)"),(unsigned long)found.count]];
    if (found.count) AddWide(self.detail,Label(HubText(@"Import a copy to keep the direct connection. Review a switch to route it through MCP Hub."),YES));
    NSMutableArray *rows = [NSMutableArray array];
    for (NSDictionary *c in found) {
        NSString *name = c[@"name"], *source = [c[@"source"] isEqual:@"Selected file"] ? HubText(@"Selected file") : c[@"source"];
        NSString *target = [c[@"target"] isKindOfClass:NSString.class] ? c[@"target"] : nil;
        BOOL conflict = [c[@"conflict"] boolValue] || [c[@"ambiguous"] boolValue];
        NSStackView *controls = Stack(NSUserInterfaceLayoutOrientationVertical,4);
        controls.alignment = NSLayoutAttributeTrailing;
        if (!conflict && ![c[@"exists"] boolValue] && ![c[@"reuse"] isKindOfClass:NSString.class])
            [controls addArrangedSubview:[self button:HubText(@"Import a copy") command:@{@"op":@"import",@"id":c[@"id"]}]];
        if (conflict || [c[@"canSwitch"] boolValue]) {
            HubButton *review = [HubButton buttonWithTitle:HubText(conflict ? @"Compare…" : @"Review switch…") target:self action:@selector(reviewCandidate:)];
            review.command = c;
            [controls addArrangedSubview:review];
        } else if ([c[@"exists"] boolValue]) [controls addArrangedSubview:Label(HubText(@"Registered"),YES)];
        else if ([c[@"reuse"] isKindOfClass:NSString.class])
            [controls addArrangedSubview:Label([NSString stringWithFormat:HubText(@"Registered as %@"),c[@"reuse"]],YES)];
        NSString *title = conflict ? [NSString stringWithFormat:HubText(@"%@ · Review conflict"),name] : name;
        [rows addObject:Row(title,target ? [NSString stringWithFormat:@"%@ · %@",source,target] : source,controls)];
    }
    if (rows.count) AddWide(self.detail, Group(rows));
    else AddWide(self.detail, Label(HubText(@"No servers found in this source."),YES));
    for (NSString *warning in self.snapshot[@"warnings"]) AddWide(self.detail, Label(HubMessage(warning),YES));
}
- (void)reviewCandidate:(HubButton *)sender {
    self.previewCandidateID = sender.command[@"id"];
    [self send:@{@"op":@"previewImport",@"id":self.previewCandidateID}];
}
- (void)displayImportReview:(NSDictionary *)c {
    BOOL conflict = [c[@"conflict"] boolValue], ambiguous = [c[@"ambiguous"] boolValue];
    BOOL canSwitch = [c[@"canSwitch"] boolValue] && !c[@"switchError"];
    NSString *name = c[@"name"], *client = c[@"source"];
    NSAlert *alert = [NSAlert new];
    alert.messageText = HubText((conflict || ambiguous) ? @"Compare server registrations" : @"Review connection change");
    if (c[@"switchError"]) alert.informativeText = HubMessage(c[@"switchError"]);
    else alert.informativeText = canSwitch
        ? [NSString stringWithFormat:HubText(@"Switching replaces the direct connection from %@ to %@ with a connection through MCP Hub. A backup is saved first."),client,name]
        : HubText(@"Import a separate copy under a new name. The existing hub registration stays in place.");
    NSStackView *fields = Stack(NSUserInterfaceLayoutOrientationVertical,6);
    [fields.widthAnchor constraintEqualToConstant:360].active = YES;
    NSString *target = [c[@"target"] isKindOfClass:NSString.class] ? c[@"target"] : HubText(@"Unknown");
    AddWide(fields,Label([NSString stringWithFormat:@"%@ · %@\n%@",client,name,target],NO));
    if ([c[@"file"] isKindOfClass:NSString.class]) AddWide(fields,Label([c[@"file"] stringByAbbreviatingWithTildeInPath],YES));
    if (canSwitch && [c[@"registrationName"] isKindOfClass:NSString.class])
        AddWide(fields,Label([NSString stringWithFormat:HubText(@"Hub name in the client: %@"),c[@"registrationName"]],YES));
    NSTextField *newName = nil;
    NSPopUpButton *match = nil;
    if (conflict) {
        NSString *existing = [c[@"registeredTarget"] isKindOfClass:NSString.class] ? c[@"registeredTarget"] : HubText(@"Unknown");
        AddWide(fields,Label([NSString stringWithFormat:@"MCP Hub · %@\n%@",name,existing],NO));
        NSArray *keys = c[@"differentFields"];
        if (keys.count) AddWide(fields,Label([NSString stringWithFormat:HubText(@"Different settings: %@"),[keys componentsJoinedByString:@", "]],YES));
        NSStackView *files = Stack(NSUserInterfaceLayoutOrientationHorizontal, 6);
        if ([c[@"file"] isKindOfClass:NSString.class]) {
            HubButton *sourceFile = [HubButton buttonWithTitle:HubText(@"Show source file") target:self action:@selector(revealHarness:)];
            sourceFile.command = @{@"path":c[@"file"]};
            [files addArrangedSubview:sourceFile];
        }
        if (self.settings[@"configPath"]) {
            HubButton *hubFile = [HubButton buttonWithTitle:HubText(@"Show hub file") target:self action:@selector(revealHarness:)];
            hubFile.command = @{@"path":self.settings[@"configPath"]};
            [files addArrangedSubview:hubFile];
        }
        if (files.arrangedSubviews.count) [fields addArrangedSubview:files];
    }
    NSArray *matches = c[@"matches"];
    if ((conflict || ambiguous) && canSwitch && matches.count) {
        AddWide(fields,Label(HubText(@"Hub registration for the switch"),YES));
        match = [NSPopUpButton new];
        if (conflict) [match addItemWithTitle:HubText(@"Register under a new name")];
        for (NSString *key in matches) {
            [match.menu addItemWithTitle:key action:nil keyEquivalent:@""].representedObject = key;
        }
        AddWide(fields,match);
    }
    if (conflict || (ambiguous && !canSwitch)) {
        AddWide(fields,Label(HubText(@"New name in MCP Hub"),YES));
        newName = [NSTextField textFieldWithString:c[@"suggestedName"] ?: @""];
        [newName setAccessibilityLabel:HubText(@"New name in MCP Hub")];
        AddWide(fields,newName);
    } else if (!ambiguous) {
        NSString *dest = [c[@"reuse"] isKindOfClass:NSString.class] ? c[@"reuse"] : name;
        AddWide(fields,Label([NSString stringWithFormat:HubText(@"After switching: %@ → MCP Hub → %@"), client,dest],NO));
    }
    [fields setFrameSize:fields.fittingSize]; alert.accessoryView = fields;
    BOOL noChange = !newName && !canSwitch;
    [alert addButtonWithTitle:HubText(noChange ? @"Close" : newName ? @"Import a copy" : @"Back up and switch")];
    if (!noChange) [alert addButtonWithTitle:HubText(@"Cancel")];
    if (newName && canSwitch) [alert addButtonWithTitle:HubText(@"Back up and switch")];
    [alert beginSheetModalForWindow:self.window completionHandler:^(NSModalResponse choice) {

        if (noChange || choice == NSAlertSecondButtonReturn || choice < NSAlertFirstButtonReturn) return;
        BOOL copyOnly = newName && choice == NSAlertFirstButtonReturn;
        NSMutableDictionary *cmd = [@{@"op":copyOnly ? @"import" : @"importAndSwitch",@"id":c[@"id"]} mutableCopy];
        if (!copyOnly && c[@"registrationName"]) cmd[@"registrationName"] = c[@"registrationName"];
        if (!copyOnly && match.selectedItem.representedObject) cmd[@"reuse"] = match.selectedItem.representedObject;
        else if (newName) cmd[@"destinationName"] = newName.stringValue;
        else if ([c[@"reuse"] isKindOfClass:NSString.class]) cmd[@"reuse"] = c[@"reuse"];
        [self send:cmd];
    }];
}
- (void)showHarnesses {
    self.window.title = HubText(@"Harnesses");
    AddWide(self.detail, Row(HubText(@"User configuration"), HubText(@"Install MCP Hub for each harness. Existing direct connections stay in place."),
        [self button:HubText(@"Check again") command:@{@"op":@"checkClients"}]));
    if (!self.harnesses) {
        AddWide(self.detail, Label(HubText(@"Reading configurations…"), YES));
        return;
    }
    NSMutableArray *rows = [NSMutableArray array];
    for (NSDictionary *item in self.harnesses) {
        NSString *client = item[@"client"], *state = item[@"state"], *path = item[@"path"];
        BOOL installed = [state isEqual:@"installed"], blocked = [state isEqual:@"blocked"];
        NSMutableArray *lines = [NSMutableArray array];
        if (blocked) [lines addObject:[NSString stringWithFormat:HubText(@"Cannot install · %@"), HubMessage(item[@"reason"])]];
        else if ([state isEqual:@"nameConflict"]) [lines addObject:HubText(@"Name conflict · hub is already in use")];
        else if (installed) [lines addObject:[NSString stringWithFormat:HubText(@"Configured as %@"), item[@"name"]]];
        else [lines addObject:[state isEqual:@"newFile"] ? HubText(@"Not installed · Creates a configuration file") : HubText(@"Not installed · Adds hub to the existing configuration")];
        NSString *last = self.harnessConnections[client];
        if (last) [lines addObject:[NSString stringWithFormat:HubText(@"Last confirmed MCP connection: %@"), LastChecked(last)]];
        else if (installed) [lines addObject:HubText(@"Awaiting a connection. Reopen the client to connect.")];
        NSArray *duplicates = item[@"duplicates"], *different = item[@"different"];
        if (duplicates.count) [lines addObject:[NSString stringWithFormat:HubText(@"Also connected directly: %@"), [duplicates componentsJoinedByString:@", "]]];
        if (different.count) [lines addObject:[NSString stringWithFormat:HubText(@"Same server name, different settings: %@"), [different componentsJoinedByString:@", "]]];
        if ([item[@"overrides"] count]) [lines addObject:[NSString stringWithFormat:HubText(@"Project registrations to review: %@"), [item[@"overrides"] componentsJoinedByString:@", "]]];
        [lines addObject:path.stringByAbbreviatingWithTildeInPath];
        NSStackView *actions = Stack(NSUserInterfaceLayoutOrientationVertical, 4);
        actions.alignment = NSLayoutAttributeTrailing;
        if ([state isEqual:@"nameConflict"]) {
            NSString *title = [NSString stringWithFormat:HubText(@"Install as %@"), item[@"name"]];
            [actions addArrangedSubview:[self button:title command:@{@"op":@"installClient", @"client":client, @"registrationName":item[@"name"]}]];
        } else if (!blocked && !installed) [actions addArrangedSubview:[self button:HubText(@"Install Hub") command:@{@"op":@"installClient", @"client":client}]];
        if (duplicates.count || different.count) {
            HubButton *review = [HubButton buttonWithTitle:HubText(@"Review connections") target:self action:@selector(reviewHarness:)];
            review.command = item;
            [actions addArrangedSubview:review];
        }
        if (installed || blocked || [item[@"overrides"] count] || [state isEqual:@"nameConflict"]) {
            HubButton *reveal = [HubButton buttonWithTitle:HubText(@"Show in Finder") target:self action:@selector(revealHarness:)];
            reveal.command = item;
            [actions addArrangedSubview:reveal];
        }
        for (NSButton *button in actions.arrangedSubviews) {
            [button setAccessibilityLabel:[NSString stringWithFormat:@"%@ · %@",client,button.title]];
        }
        BOOL issue = blocked || [state isEqual:@"nameConflict"] || duplicates.count || different.count || [item[@"overrides"] count];
        NSString *symbol = issue ? @"exclamationmark.triangle" : last ? @"checkmark.circle.fill" : installed ? @"clock" : @"circle";
        NSImageView *icon = [NSImageView imageViewWithImage:[NSImage imageWithSystemSymbolName:symbol accessibilityDescription:nil]];
        icon.contentTintColor = issue ? NSColor.systemOrangeColor : last ? NSColor.systemGreenColor : NSColor.tertiaryLabelColor;
        [icon.widthAnchor constraintEqualToConstant:18].active = YES;
        NSStackView *row = Stack(NSUserInterfaceLayoutOrientationHorizontal, 10);
        [row addArrangedSubview:icon];
        NSView *settings = Row(client,[lines componentsJoinedByString:@"\n"],actions);
        [row addArrangedSubview:settings];
        [settings.trailingAnchor constraintEqualToAnchor:row.trailingAnchor].active = YES;
        [rows addObject:row];
    }
    if (rows.count) AddWide(self.detail, Group(rows));
}
- (void)reviewHarness:(HubButton *)sender {
    self.page = @"import"; self.notice = nil;
    self.reviewingClient = sender.command[@"client"];
    [self updateNavigation];
    [self discoverSource:@{@"path":sender.command[@"path"]}];
    [self.scroll.documentView scrollPoint:NSZeroPoint];
}
- (void)revealHarness:(HubButton *)sender {
    NSString *file = sender.command[@"path"];
    while (file.length > 1 && ![NSFileManager.defaultManager fileExistsAtPath:file])
        file = file.stringByDeletingLastPathComponent;
    if (file.length) [NSWorkspace.sharedWorkspace activateFileViewerSelectingURLs:@[[NSURL fileURLWithPath:file]]];
}
- (void)showServer:(NSDictionary *)s {
    NSString *name = s[@"name"];
    self.window.title = name;
    [self section:HubText(@"Connection")];
    BOOL enabled = s[@"enabled"] ? [s[@"enabled"] boolValue] : ![s[@"status"] isEqual:@"Disabled"];
    NSSwitch *enableServer = [self control:HubText(@"Enable server") enabled:enabled
        command:@{@"op":@"setServerEnabled", @"name":name}];
    NSMutableArray *info = [NSMutableArray arrayWithObject:Row(HubText(@"Enable server"), nil, enableServer)];
    NSButton *check = enabled ? [self button:HubText(@"Check now") command:@{@"op":@"refresh", @"name":name}] : nil;
    [info addObject:Row(HubText(@"Status"), HubMessage(s[@"status"]), check)];
    [info addObject:Row(HubText(@"Transport"), nil, Label(s[@"transport"], YES))];
    if ([s[@"latency"] isKindOfClass:NSNumber.class] && [s[@"status"] isEqual:@"Connected"])
        [info addObject:Row(HubText(@"Latency"), nil, Label([NSString stringWithFormat:@"%@ ms", s[@"latency"]], YES))];
    if ([s[@"checked"] isKindOfClass:NSString.class])
        [info addObject:Row(HubText(@"Last checked"), nil, Label(LastChecked(s[@"checked"]), YES))];
    if (enabled && [s[@"oauth"] boolValue] && ![s[@"status"] isEqual:@"Connected"])
        [info addObject:Row(HubText(@"Authentication"), nil, [self button:HubText(@"Sign in with browser") command:@{@"op":@"authorize", @"name":name}])];
    AddWide(self.detail, Group(info));
    if (!enabled) return;
    NSString *count = ToolCount(s);
    [self section:count ? [NSString stringWithFormat:HubText(@"Tools · %@ enabled"), count] : HubText(@"Tools")];
    NSMutableArray *tools = [NSMutableArray array];
    for (NSDictionary *tool in s[@"tools"]) {
        NSString *raw = tool[@"name"];
        NSString *alias = tool[@"public_name"];
        NSSwitch *toggle = [self control:raw enabled:[tool[@"enabled"] boolValue]
            command:@{@"op":@"toggle", @"name":name, @"tool":raw}];
        HubButton *inspect = [HubButton buttonWithTitle:raw target:self action:@selector(inspectTool:)];
        inspect.command = @{@"name":name, @"tool":raw};
        inspect.bordered = NO;
        inspect.alignment = NSTextAlignmentLeft;
        inspect.image = [NSImage imageWithSystemSymbolName:@"chevron.right" accessibilityDescription:nil];
        inspect.imagePosition = NSImageLeft;
        inspect.toolTip = HubText(@"View details and test this tool");
        [inspect setAccessibilityLabel:[NSString stringWithFormat:HubText(@"Inspect %@"), raw]];
        NSMutableAttributedString *title = [[NSMutableAttributedString alloc] initWithString:raw];
        if ([alias isKindOfClass:NSString.class] && ![alias isEqual:raw]) {
            [title appendAttributedString:[[NSAttributedString alloc] initWithString:[@"\n" stringByAppendingString:alias]
                attributes:@{NSFontAttributeName:[NSFont systemFontOfSize:NSFont.smallSystemFontSize],
                    NSForegroundColorAttributeName:NSColor.secondaryLabelColor}]];
        }
        inspect.attributedTitle = title;
        [inspect setContentCompressionResistancePriority:NSLayoutPriorityDefaultLow forOrientation:NSLayoutConstraintOrientationHorizontal];
        NSStackView *row = Stack(NSUserInterfaceLayoutOrientationHorizontal, 10);
        row.distribution = NSStackViewDistributionFill;
        [row addArrangedSubview:inspect];
        [row addArrangedSubview:toggle];
        [toggle setContentHuggingPriority:NSLayoutPriorityRequired forOrientation:NSLayoutConstraintOrientationHorizontal];
        [toggle.trailingAnchor constraintEqualToAnchor:row.trailingAnchor].active = YES;
        [row.heightAnchor constraintGreaterThanOrEqualToConstant:34].active = YES;
        [tools addObject:row];
    }
    if (tools.count) AddWide(self.detail, Group(tools));
    else AddWide(self.detail, Label(HubText(@"No tools available."), YES));
}
- (NSDictionary *)toolNamed:(NSString *)raw server:(NSString *)name {
    for (NSDictionary *server in self.snapshot[@"servers"]) {
        if (![server[@"name"] isEqual:name]) continue;
        for (NSDictionary *tool in server[@"tools"]) if ([tool[@"name"] isEqual:raw]) return tool;
    }
    return nil;
}
- (void)inspectTool:(HubButton *)sender {
    [self inspectToolNamed:sender.command[@"tool"] server:sender.command[@"name"] testCall:NO];
}
- (void)inspectToolNamed:(NSString *)raw server:(NSString *)server testCall:(BOOL)testCall {
    NSDictionary *tool = [self toolNamed:raw server:server];
    if (!tool || self.window.attachedSheet) return;
    __weak HubDesktop *owner = self;
    self.inspector = [[ToolInspector alloc] initWithServer:server tool:tool send:^(NSDictionary *command) {
        [owner send:command];
    }];
    if (testCall) [self.inspector selectTestCall];
    [self.window beginSheet:self.inspector.window completionHandler:^(__unused NSModalResponse response) {
        owner.inspector = nil;
    }];
}
- (void)openServerEditor:(id)sender {
    if (self.window.attachedSheet) return;
    __weak HubDesktop *owner = self;
    self.serverEditor = [[ServerEditor alloc] initWithSend:^(NSDictionary *command) { [owner send:command]; }];
    [self.window beginSheet:self.serverEditor.window completionHandler:^(__unused NSModalResponse response) {
        owner.serverEditor = nil;
    }];
}
- (void)chooseFile:(id)sender {
    NSOpenPanel *panel = NSOpenPanel.openPanel;
    panel.canChooseDirectories = NO;
    [panel beginSheetModalForWindow:self.window completionHandler:^(NSModalResponse result) {
        if (result == NSModalResponseOK && panel.URL.path) {
            self.reviewingClient = panel.URL.lastPathComponent;
            [self discoverSource:@{@"path":panel.URL.path}];
        }
    }];
}
- (void)pasteCard:(id)sender {
    NSString *url = [NSPasteboard.generalPasteboard stringForType:NSPasteboardTypeString];
    if (url.length) [self discoverSource:@{@"url":url}];
    else [self apply:@{@"notice":HubText(@"Copy a server card or catalog URL first.")}];
}
- (void)copyAgent:(id)sender {
    NSData *data = [NSJSONSerialization dataWithJSONObject:self.settings[@"agent"] options:NSJSONWritingPrettyPrinted error:nil];
    [NSPasteboard.generalPasteboard clearContents];
    [NSPasteboard.generalPasteboard setString:[[NSString alloc] initWithData:data encoding:NSUTF8StringEncoding] forType:NSPasteboardTypeString];
    [self apply:@{@"notice":HubText(@"Agent configuration copied.")}];
}
- (void)editConfig:(id)sender {
    NSURL *file = [NSURL fileURLWithPath:self.settings[@"configPath"]];
    NSURL *editor = [NSWorkspace.sharedWorkspace URLForApplicationWithBundleIdentifier:@"com.apple.TextEdit"];
    if (!editor) { [self apply:@{@"notice":HubText(@"TextEdit is unavailable.")}]; return; }
    [NSWorkspace.sharedWorkspace openURLs:@[file] withApplicationAtURL:editor configuration:NSWorkspaceOpenConfiguration.configuration
        completionHandler:^(__unused NSRunningApplication *app, NSError *error) {
            if (error) dispatch_async(dispatch_get_main_queue(), ^{ [self apply:@{@"notice":error.localizedDescription}]; });
        }];
}
@end

static HubDesktop *desktop;
void hub_receive(const char *text) {
    @autoreleasepool {
        NSDictionary *event = Decode(text);
        if (event) dispatch_async(dispatch_get_main_queue(), ^{ [desktop apply:event]; });
    }
}
void hub_run(bool background, const char *settings, void *context, HubAction action) {
    @autoreleasepool {
        [NSApplication sharedApplication];
        desktop = [HubDesktop new];
        desktop.settings = Decode(settings);
        desktop.cliInstalled = [desktop.settings[@"cliInstalled"] boolValue];
        desktop.cliPath = [desktop.settings[@"cliPath"] isKindOfClass:NSString.class] ? desktop.settings[@"cliPath"] : nil;
        desktop.login = [desktop.settings[@"login"] boolValue];
        desktop.notice = desktop.settings[@"notice"];
        desktop.context = context;
        desktop.action = action;
        desktop.background = background;
        NSApp.delegate = desktop;
        [NSApp run];
        desktop = nil;
    }
}

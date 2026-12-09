#import "ToolSearch.h"
#import "Localization.h"

@interface ToolSearch () <NSSearchFieldDelegate, NSTableViewDataSource, NSTableViewDelegate>
@property(copy) void (^open)(NSString *, NSString *, BOOL);
@property(copy) NSArray<NSDictionary *> *catalog, *results;
@property(strong) NSSearchField *field;
@property(strong) NSTableView *table;
@property(strong) NSTextField *status;
@property(strong) NSButton *details, *test;
@end

@implementation ToolSearch
- (instancetype)initWithOpen:(void (^)(NSString *, NSString *, BOOL))open {
    self = [super initWithFrame:NSZeroRect];
    if (!self) return nil;
    self.open = open;
    self.field = [NSSearchField new];
    self.field.placeholderString = HubText(@"Search by original or exposed tool name");
    [self.field setAccessibilityLabel:HubText(@"Find Tool")];
    self.field.delegate = self;
    self.table = [NSTableView new];
    self.table.style = NSTableViewStyleInset;
    self.table.headerView = nil;
    self.table.rowHeight = 44;
    self.table.allowsEmptySelection = NO;
    self.table.delegate = self;
    self.table.dataSource = self;
    self.table.target = self;
    self.table.doubleAction = @selector(openDetails:);
    [self.table setAccessibilityLabel:HubText(@"Search results")];
    NSTableColumn *column = [[NSTableColumn alloc] initWithIdentifier:@"tool"];
    column.resizingMask = NSTableColumnAutoresizingMask;
    [self.table addTableColumn:column];

    NSScrollView *list = [NSScrollView new];
    list.hasVerticalScroller = YES;
    list.autohidesScrollers = YES;
    list.borderType = NSBezelBorder;
    list.documentView = self.table;
    self.status = [NSTextField labelWithString:@""];
    self.status.textColor = NSColor.secondaryLabelColor;
    self.details = [NSButton buttonWithTitle:HubText(@"Details") target:self action:@selector(openDetails:)];
    self.test = [NSButton buttonWithTitle:HubText(@"Test Call") target:self action:@selector(openTest:)];
    NSStackView *actions = [NSStackView stackViewWithViews:@[self.details, self.test]];
    for (NSView *view in @[self.field,list,self.status,actions]) {
        view.translatesAutoresizingMaskIntoConstraints = NO;
        [self addSubview:view];
    }
    [NSLayoutConstraint activateConstraints:@[
        [self.field.leadingAnchor constraintEqualToAnchor:self.leadingAnchor constant:20],
        [self.field.trailingAnchor constraintEqualToAnchor:self.trailingAnchor constant:-20],
        [self.field.topAnchor constraintEqualToAnchor:self.safeAreaLayoutGuide.topAnchor constant:16],
        [list.leadingAnchor constraintEqualToAnchor:self.field.leadingAnchor],
        [list.trailingAnchor constraintEqualToAnchor:self.field.trailingAnchor],
        [list.topAnchor constraintEqualToAnchor:self.field.bottomAnchor constant:12],
        [list.bottomAnchor constraintEqualToAnchor:actions.topAnchor constant:-10],
        [actions.trailingAnchor constraintEqualToAnchor:list.trailingAnchor],
        [actions.bottomAnchor constraintEqualToAnchor:self.bottomAnchor constant:-14],
        [self.status.leadingAnchor constraintEqualToAnchor:list.leadingAnchor],
        [self.status.trailingAnchor constraintLessThanOrEqualToAnchor:actions.leadingAnchor constant:-6],
        [self.status.centerYAnchor constraintEqualToAnchor:actions.centerYAnchor]
    ]];
    [self filterResults];
    return self;
}
- (void)focusSearch {
    [self.window makeFirstResponder:self.field];
    [self.field selectText:nil];
}
- (void)updateServers:(NSArray<NSDictionary *> *)servers {
    NSMutableArray *catalog = [NSMutableArray array];
    for (NSDictionary *server in servers) {
        for (NSDictionary *tool in server[@"tools"]) {
            NSString *raw = tool[@"name"];
            if (!raw.length) continue;
            NSString *exposed = [tool[@"public_name"] isKindOfClass:NSString.class] ? tool[@"public_name"] : raw;
            [catalog addObject:@{@"server":server[@"name"], @"name":raw, @"exposed":exposed,
                @"enabled":@([tool[@"enabled"] boolValue])}];
        }
    }
    if ([catalog isEqual:self.catalog]) return;
    self.catalog = catalog;
    [self filterResults];
}
- (NSDictionary *)selection {
    NSInteger index = self.table.selectedRow;
    return index >= 0 && index < (NSInteger)self.results.count ? self.results[index] : nil;
}
- (void)filterResults {
    NSDictionary *selected = [self selection];
    NSString *query = [self.field.stringValue stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet];
    NSMutableArray *matches = [NSMutableArray array];
    NSInteger index = 0;
    for (NSDictionary *entry in self.catalog) {
        if (query.length && ![entry[@"name"] localizedCaseInsensitiveContainsString:query] &&
            ![entry[@"exposed"] localizedCaseInsensitiveContainsString:query]) continue;
        if ([entry[@"server"] isEqual:selected[@"server"]] && [entry[@"name"] isEqual:selected[@"name"]])
            index = (NSInteger)matches.count;
        [matches addObject:entry];
    }
    self.results = matches;
    [self.table reloadData];
    if (matches.count) {
        [self.table selectRowIndexes:[NSIndexSet indexSetWithIndex:index] byExtendingSelection:NO];
        [self.table scrollRowToVisible:index];
    }
    self.status.stringValue = matches.count ? [NSString stringWithFormat:HubText(@"Tools found: %lu"), (unsigned long)matches.count] :
        (query.length ? HubText(@"No matching tools") : HubText(@"No tools available."));
    [self updateActions];
}
- (void)controlTextDidChange:(NSNotification *)notification { [self filterResults]; }
- (BOOL)control:(NSControl *)control textView:(NSTextView *)textView doCommandBySelector:(SEL)selector {
    if (selector == @selector(insertNewline:)) { [self openDetails:nil]; return YES; }
    if (selector != @selector(moveDown:) && selector != @selector(moveUp:)) return NO;
    if (self.results.count) {
        NSInteger row = MAX(0, MIN((NSInteger)self.results.count-1, self.table.selectedRow + (selector == @selector(moveDown:) ? 1 : -1)));
        [self.table selectRowIndexes:[NSIndexSet indexSetWithIndex:row] byExtendingSelection:NO];
        [self.table scrollRowToVisible:row];
    }
    return YES;
}
- (void)openDetails:(id)sender {
    NSDictionary *entry = [self selection];
    if (entry) self.open(entry[@"server"], entry[@"name"], NO);
}
- (void)openTest:(id)sender {
    NSDictionary *entry = [self selection];
    if ([entry[@"enabled"] boolValue]) self.open(entry[@"server"], entry[@"name"], YES);
}
- (void)updateActions {
    self.details.enabled = [self selection] != nil;
    self.test.enabled = [[self selection][@"enabled"] boolValue];
}
- (void)tableViewSelectionDidChange:(NSNotification *)note { [self updateActions]; }
- (NSInteger)numberOfRowsInTableView:(NSTableView *)tableView { return self.results.count; }
- (NSView *)tableView:(NSTableView *)tableView viewForTableColumn:(NSTableColumn *)column row:(NSInteger)row {
    NSDictionary *entry = self.results[row];
    NSTextField *name = [NSTextField labelWithString:entry[@"name"]];
    name.font = [NSFont systemFontOfSize:NSFont.systemFontSize weight:NSFontWeightMedium];
    NSMutableArray *context = [NSMutableArray arrayWithObject:entry[@"server"]];
    if (![entry[@"name"] isEqual:entry[@"exposed"]]) [context addObject:entry[@"exposed"]];
    if (![entry[@"enabled"] boolValue]) [context addObject:HubText(@"Disabled")];
    NSTextField *subtitle = [NSTextField labelWithString:[context componentsJoinedByString:@" · "]];
    subtitle.font = [NSFont systemFontOfSize:NSFont.smallSystemFontSize];
    subtitle.textColor = NSColor.secondaryLabelColor;
    NSView *cell = [NSTableCellView new];
    for (NSTextField *field in @[name,subtitle]) {
        field.translatesAutoresizingMaskIntoConstraints = NO;
        field.lineBreakMode = NSLineBreakByTruncatingTail;
        [cell addSubview:field];
        [field.leadingAnchor constraintEqualToAnchor:cell.leadingAnchor constant:6].active = YES;
        [field.trailingAnchor constraintEqualToAnchor:cell.trailingAnchor constant:-4].active = YES;
    }
    [name.bottomAnchor constraintEqualToAnchor:cell.centerYAnchor].active = YES;
    [subtitle.topAnchor constraintEqualToAnchor:cell.centerYAnchor constant:1].active = YES;
    cell.toolTip = [NSString stringWithFormat:@"%@\n%@",name.stringValue,subtitle.stringValue];
    return cell;
}
@end

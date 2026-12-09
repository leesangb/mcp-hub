// Exercise the same AppKit target/action and sidebar selection used in the app.
#import "../native/Dashboard.m"

static void capture(void *context, const char *message) {
    [(__bridge NSMutableArray *)context addObject:Decode(message)];
}

static NSControl *controlWithText(NSView *view, NSString *text) {
    if ([view isKindOfClass:NSTextField.class] && [[(NSTextField *)view stringValue] isEqual:text]) return (NSControl *)view;
    if ([view isKindOfClass:NSButton.class] && [[(NSButton *)view title] isEqual:text]) return (NSControl *)view;
    for (NSView *child in view.subviews) {
        NSControl *found = controlWithText(child, text);
        if (found) return found;
    }
    return nil;
}

int main(void) {
    @autoreleasepool {
        [NSApplication sharedApplication];
        BOOL korean = [NSProcessInfo.processInfo.arguments.lastObject isEqual:@"ko"];
        HubDesktop *ui = [HubDesktop new];
        NSMutableArray *commands = [NSMutableArray array];
        ui.context = (__bridge void *)commands;
        ui.action = capture;
        NSDictionary *(^server)(NSString *) = ^(NSString *name) {
            return @{@"name":name, @"transport":@"stdio", @"status":@"Connected",
                @"tools":@[@{@"name":@"echo", @"enabled":@YES, @"description":@"Repeat text", @"public_name":[name stringByAppendingString:@"__echo"],
                    @"inputSchema":@{@"type":@"object", @"properties":@{@"text":@{@"type":@"string",@"examples":@[@"hello"]},
                        @"config":@{@"$ref":@"#/$defs/config"}}, @"$defs":@{@"config":@{@"type":@"object",
                        @"properties":@{@"mode":@{@"enum":@[@"fast",@"slow"]}, @"count":@{@"type":@"integer",@"minimum":@3}}}}}}]};
        };
        HubDesktop *searchUI = [HubDesktop new];
        [searchUI makeWindow];
        [searchUI apply:@{@"servers":@[server(@"First"),server(@"Second")]}];
        NSUInteger searchRow = [[searchUI.navigation valueForKey:@"id"] indexOfObject:@"toolSearch"];
        [searchUI.sidebar selectRowIndexes:[NSIndexSet indexSetWithIndex:searchRow] byExtendingSelection:NO];
        NSCAssert([searchUI.window.title isEqual:(korean ? @"도구 검색" : @"Find Tool")], @"Search should be available from the sidebar");
        ToolSearch *search = searchUI.toolSearch;
        NSSearchField *field = [search valueForKey:@"field"];
        NSTableView *results = [search valueForKey:@"table"];
        field.stringValue = @"echo";
        [(id<NSSearchFieldDelegate>)field.delegate controlTextDidChange:[NSNotification notificationWithName:NSControlTextDidChangeNotification object:field]];
        NSCAssert(results.numberOfRows == 2, @"Raw name search should include tools on both servers");
        field.stringValue = @"SECOND__ECHO";
        [(id<NSSearchFieldDelegate>)field.delegate controlTextDidChange:[NSNotification notificationWithName:NSControlTextDidChangeNotification object:field]];
        NSCAssert(results.numberOfRows == 1, @"Exposed alias should resolve without case sensitivity");
        NSButton *testResult = (NSButton *)controlWithText(search,korean ? @"호출 테스트" : @"Test Call");
        [testResult performClick:nil];
        NSCAssert([searchUI.inspector.serverName isEqual:@"Second"] && [searchUI.inspector.toolName isEqual:@"echo"] &&
            [[(NSTabView *)[searchUI.inspector valueForKey:@"tabs"] selectedTabViewItem].identifier isEqual:@"test"],
            @"Open the matched server's test editor without making a call");
        [searchUI.window endSheet:searchUI.inspector.window];
        [searchUI apply:@{@"servers":@[server(@"First")]}];
        NSCAssert(results.numberOfRows == 0 && !testResult.enabled && [field.stringValue isEqual:@"SECOND__ECHO"],
            @"A catalog update must remove stale matches and preserve the query");
        ui.snapshot = @{@"servers":@[]};
        [ui makeWindow];
        NSButton *cliInstall = (NSButton *)controlWithText(ui.detail,korean ? @"CLI 설치" : @"Install CLI");
        NSCAssert(cliInstall.enabled, @"General must offer CLI installation");
        [cliInstall performClick:nil];
        NSCAssert([commands.lastObject[@"op"] isEqual:@"installCLI"], @"Install the local command-line tool");
        [ui apply:@{@"cliPath":@"/opt/homebrew/bin/mh",@"cliError":NSNull.null}];
        NSButton *installed = (NSButton *)controlWithText(ui.detail,korean ? @"CLI 설치됨" : @"CLI installed");
        NSCAssert(installed && !installed.enabled, @"Show confirmed installation");
        [commands removeAllObjects];
        NSCAssert([[ui.navigation valueForKey:@"title"] containsObject:(korean ? @"서버 · 0/0 연결됨" : @"Servers · 0/0 connected")], @"Empty snapshot needs a zero count");
        NSDictionary *disabled = @{@"name":@"Off", @"status":@"Disabled", @"tools":@[]};
        NSDictionary *offline = @{@"name":@"First", @"status":@"Disconnected", @"tools":@[]};
        [ui apply:@{@"servers":@[offline, server(@"Second"), disabled]}];
        NSCAssert([[ui.navigation valueForKey:@"title"] containsObject:(korean ? @"서버 · 1/3 연결됨" : @"Servers · 1/3 connected")], @"Only responsive servers count");
        NSDictionary *first = @{@"name":@"First", @"status":@"Connected", @"tools":@[]};
        NSMutableDictionary *secondServer = server(@"Second").mutableCopy;
        secondServer[@"checked"] = @"2026-12-07T16:15:23Z";
        NSDictionary *echo = [secondServer[@"tools"] firstObject];
        NSDictionary *paused = @{@"name":@"lookup", @"enabled":@NO};
        secondServer[@"tools"] = @[echo, paused];
        [ui apply:@{@"servers":@[first, secondServer.copy, disabled]}];
        NSCAssert([[ui.navigation valueForKey:@"title"] containsObject:(korean ? @"서버 · 2/3 연결됨" : @"Servers · 2/3 connected")], @"Recovery must update the count");
        NSCAssert([ui.window.title isEqual:(korean ? @"일반" : @"General")] && ui.sidebar.selectedRow == 0,
            @"Initial snapshots and health updates must keep General selected");
        NSUInteger second = [[ui.navigation valueForKey:@"id"] indexOfObject:@"server/Second"];
        [ui.sidebar selectRowIndexes:[NSIndexSet indexSetWithIndex:second] byExtendingSelection:NO];
        NSCAssert([ui.window.title isEqual:@"Second"], @"Selected server should own the native window title");

        NSCalendar *calendar = [[NSCalendar alloc] initWithCalendarIdentifier:NSCalendarIdentifierGregorian];
        calendar.timeZone = [NSTimeZone timeZoneWithName:@"Asia/Seoul"];
        NSDate *localCheck = [calendar dateWithEra:1 year:2026 month:12 day:8 hour:1 minute:15 second:23 nanosecond:0];
        NSString *expectedCheck = [NSDateFormatter localizedStringFromDate:localCheck
            dateStyle:NSDateFormatterMediumStyle timeStyle:NSDateFormatterMediumStyle];
        NSCAssert(controlWithText(ui.detail, korean ? @"마지막 확인" : @"Last checked") && controlWithText(ui.detail, expectedCheck),
            @"The server detail must display the local date and time of the check");
        NSCAssert([ui.navigation[second][@"status"] isEqual:@"Connected"], @"Sidebar lost server health");
        ui.statusMenu = [NSMenu new];
        [ui updateStatusMenu];
        NSCAssert([ui.statusMenu itemWithTitle:(korean ? @"서버 · 2/3 연결됨" : @"Servers · 2/3 connected")], @"Tray and sidebar totals must agree");
        NSMenuItem *menuServer = [ui.statusMenu itemWithTitle:(korean ? @"Second — 연결됨 · 도구 1/2개 켜짐" : @"Second — Connected · 1/2 tools enabled")];
        NSCAssert([menuServer.representedObject isEqual:@"Second"], @"Tray should identify the same server and status");
        NSCAssert([ui.statusMenu itemWithTitle:(korean ? @"First — 연결됨 · 도구 0/0개 켜짐" : @"First — Connected · 0/0 tools enabled")] &&
            [ui.statusMenu itemWithTitle:(korean ? @"Off — 꺼짐" : @"Off — Disabled")], @"Distinguish empty catalog from disabled server");

        NSSwitch *toggle = nil;
        NSSwitch *enableServer = nil;
        NSMutableArray *views = [NSMutableArray arrayWithObject:ui.detail];
        while (views.count) {
            NSView *view = views.lastObject;
            [views removeLastObject];
            if ([view isKindOfClass:NSSwitch.class]) {
                NSSwitch *control = (NSSwitch *)view;
                if ([control.accessibilityLabel isEqual:@"echo"]) toggle = control;
                if ([control.accessibilityLabel isEqual:(korean ? @"서버 켜기" : @"Enable server")]) enableServer = control;
            }
            [views addObjectsFromArray:view.subviews];
        }
        NSCAssert(enableServer && enableServer.state == NSControlStateValueOn, @"The server needs its own switch");
        enableServer.state = NSControlStateValueOff;
        [enableServer sendAction:enableServer.action to:enableServer.target];
        NSDictionary *off = @{@"op":@"setServerEnabled", @"name":@"Second", @"enabled":@NO};
        NSCAssert(CFGetTypeID((__bridge CFTypeRef)commands.lastObject[@"enabled"]) == CFBooleanGetTypeID(), @"Send JSON true/false to the broker");
        NSCAssert([commands isEqual:@[off]], @"Server switch must target the whole selected server");
        [commands removeAllObjects];
        NSCAssert(toggle && toggle.state == NSControlStateValueOn, @"The enabled tool must have a native switch");
        toggle.state = NSControlStateValueOff;
        [toggle sendAction:toggle.action to:toggle.target];
        NSDictionary *expected = @{@"op":@"toggle", @"name":@"Second", @"tool":@"echo", @"enabled":@NO};
        NSCAssert([commands isEqual:@[expected]], @"Only the selected server should receive the edit: %@", commands);
        NSMutableDictionary *mutedEcho = echo.mutableCopy;
        mutedEcho[@"enabled"] = @NO;
        secondServer[@"tools"] = @[mutedEcho, paused];
        [ui apply:@{@"servers":@[first, secondServer.copy, disabled]}];
        NSTableCellView *cell = (NSTableCellView *)[ui tableView:ui.sidebar viewForTableColumn:ui.sidebar.tableColumns.firstObject row:second];
        NSArray *labels = [cell.subviews filteredArrayUsingPredicate:[NSPredicate predicateWithBlock:^BOOL(id view, NSDictionary *bindings) {
            return [view isKindOfClass:NSTextField.class];
        }]];
        NSCAssert([[labels valueForKey:@"stringValue"] containsObject:(korean ? @"연결됨 · 도구 0/2개 켜짐" : @"Connected · 0/2 tools enabled")], @"Sidebar should reflect the latest switches");
        [ui updateStatusMenu];
        NSCAssert([ui.statusMenu itemWithTitle:(korean ? @"Second — 연결됨 · 도구 0/2개 켜짐" : @"Second — Connected · 0/2 tools enabled")], @"Tray should reflect the latest switches");
        secondServer[@"tools"] = @[echo, paused];
        [ui apply:@{@"servers":@[first, secondServer.copy, disabled]}];

        NSPopUpButton *period = [ui healthIntervalPicker];
        NSCAssert(period.selectedTag == 5 && period.numberOfItems == 6, @"Default interval should be five minutes");
        [period selectItemWithTag:0];
        [period sendAction:period.action to:period.target];
        NSDictionary *manual = @{@"op":@"setHealthInterval", @"minutes":@0};
        NSCAssert([commands.lastObject isEqual:manual], @"Manual mode should stop periodic health checks");
        [commands removeLastObject];

        HubButton *inspect = [HubButton new];
        inspect.command = @{@"name":@"Second", @"tool":@"echo"};
        [ui inspectTool:inspect];
        ToolInspector *inspector = ui.inspector;
        NSCAssert([inspector.window.title isEqual:(korean ? @"도구 정보" : @"Tool details")],
            @"Inspector chrome must use the selected language");
        NSTextField *description = [inspector valueForKey:@"descriptionField"];
        NSTextField *name = [inspector valueForKey:@"rawName"];
        NSTextView *schemaText = [inspector valueForKey:@"schemaText"];
        NSCAssert([description.stringValue isEqual:@"Repeat text"] && [name.stringValue isEqual:@"echo"] &&
            [Decode(schemaText.string.UTF8String)[@"type"] isEqual:@"object"], @"Details and schema must be separate");
        NSTextView *arguments = [inspector valueForKey:@"arguments"];
        NSButton *run = [inspector valueForKey:@"run"];
        NSDictionary *sample = @{@"text":@"hello", @"config":@{@"mode":@"fast", @"count":@3}};
        NSCAssert([Decode(arguments.string.UTF8String) isEqual:sample], @"Nested example did not follow the schema");
        NSUInteger keyStart = [arguments.string rangeOfString:@"\"text\""].location;
        NSUInteger valueStart = [arguments.string rangeOfString:@"\"hello\""].location;
        id keyColor = [arguments.layoutManager temporaryAttribute:NSForegroundColorAttributeName atCharacterIndex:keyStart effectiveRange:NULL];
        id valueColor = [arguments.layoutManager temporaryAttribute:NSForegroundColorAttributeName atCharacterIndex:valueStart effectiveRange:NULL];
        NSCAssert(keyColor && valueColor && ![keyColor isEqual:valueColor], @"Keys and values need distinct syntax colors");
        arguments.string = @"{\"text\":\"my edit\"}";
        [arguments didChangeText];
        NSMutableDictionary *changed = [ui toolNamed:@"echo" server:@"Second"].mutableCopy;
        changed[@"inputSchema"] = @{@"type":@"object", @"properties":@{@"text":@{@"default":@"updated"}}};
        [inspector updateTool:changed];
        NSCAssert([Decode(arguments.string.UTF8String)[@"text"] isEqual:@"my edit"], @"Refresh discarded edited arguments");
        [[inspector valueForKey:@"fillExample"] performClick:nil];
        NSCAssert([Decode(arguments.string.UTF8String)[@"text"] isEqual:@"updated"] && commands.count == 1,
            @"Refill must use the new schema without sending a call");
        arguments.string = @"[]";
        [run performClick:nil];
        NSCAssert(commands.count == 1, @"Invalid arguments must not invoke the tool");
        arguments.string = @"{\"text\":\"hello\"}";
        [run performClick:nil];
        NSDictionary *call = commands.lastObject;
        NSCAssert([call[@"op"] isEqual:@"testTool"] && [call[@"name"] isEqual:@"Second"] &&
            [call[@"arguments"][@"text"] isEqual:@"hello"] && !run.enabled, @"Incorrect test call");
        [inspector receive:@{@"toolCall":@"old", @"result":@{}}];
        NSCAssert(!run.enabled, @"Stale response cleared an active call");
        [inspector receive:@{@"toolCall":call[@"requestId"], @"result":@{@"structuredContent":@{@"value":@123}}}];
        NSTextView *result = [inspector valueForKey:@"result"];
        NSCAssert(run.enabled && [result.string containsString:@"123"], @"Missing structured result");
        [inspector updateTool:@{@"name":@"echo", @"enabled":@NO}];
        NSCAssert(!run.enabled, @"Disabled tool must not be runnable");
        [ui.window endSheet:inspector.window];
        [[NSRunLoop currentRunLoop] runUntilDate:[NSDate dateWithTimeIntervalSinceNow:0.35]];

        [ui apply:@{@"servers":@[server(@"First")]}];
        NSCAssert([ui.page isEqual:@"general"] && [ui.window.title isEqual:(korean ? @"일반" : @"General")],
            @"A removed server should return the user to General");

        [ui navigate:@"harnesses"];
        NSCAssert([commands.lastObject[@"op"] isEqual:@"checkClients"], @"Opening Harnesses must run preflight");
        [ui apply:@{@"harnesses":@[@{@"client":@"Codex",@"path":@"/tmp/codex/config.toml",@"state":@"installed",@"name":@"hub"}]}];
        NSString *registered=korean ? @"설정 등록됨 · 등록 이름 hub" : @"Configured as hub";
        NSString *pending=korean ? @"연결 확인 대기 중 · 클라이언트를 다시 열어 연결하세요." : @"Awaiting a connection. Reopen the client to connect.";
        NSString *path=@"/tmp/codex/config.toml";
        NSCAssert(controlWithText(ui.detail,[@[registered,pending,path] componentsJoinedByString:@"\n"]), @"Registration should give restart guidance until a handshake");
        [ui apply:@{@"harnessConnections":@{@"Codex":@"2026-12-07T16:15:23Z"}}];
        NSString *lastConnection=[NSString stringWithFormat:korean ? @"마지막 MCP 연결 확인: %@" : @"Last confirmed MCP connection: %@", expectedCheck];
        NSCAssert(controlWithText(ui.detail,[@[registered,lastConnection,path] componentsJoinedByString:@"\n"]),@"A real connection should appear with its local timestamp");
        [ui apply:@{@"harnesses":@[@{@"client":@"Codex",@"path":@"/tmp/codex/config.toml",@"state":@"blocked",@"reason":@"Invalid TOML configuration"}]}];
        NSCAssert(!controlWithText(ui.detail, korean ? @"허브 설치" : @"Install Hub"), @"Malformed configuration must have no install button");
        [ui apply:@{@"harnesses":@[@{@"client":@"Codex",@"path":@"/tmp/codex/config.toml",@"state":@"ready",@"duplicates":@[@"Sample"]}]}];
        NSButton *install = (NSButton *)controlWithText(ui.detail, korean ? @"허브 설치" : @"Install Hub");
        NSCAssert(install, @"Client install action should have a localized title");
        [install performClick:nil];
        NSDictionary *installCommand = @{@"op":@"installClient", @"client":@"Codex"};
        NSCAssert([commands.lastObject isEqual:installCommand], @"Install needs the original client identifier");
        [(NSButton *)controlWithText(ui.detail,korean ? @"연결 검토" : @"Review connections") performClick:nil];
        NSCAssert([commands.lastObject[@"path"] isEqual:@"/tmp/codex/config.toml"] && [ui.page isEqual:@"import"],@"Review the selected harness file");
        NSString *scan = commands.lastObject[@"requestId"];
        NSCAssert(controlWithText(ui.detail,korean ? @"서버를 찾는 중…" : @"Looking for servers…"),@"Discovery has a loading state");
        [ui apply:@{@"servers":@[], @"candidates":@[
            @{@"name":@"Sample", @"source":@"Codex", @"id":@"candidate-42", @"canSwitch":@YES},
            @{@"name":@"docs", @"source":@"Codex", @"id":@"conflict-id", @"canSwitch":@YES, @"conflict":@YES,
                @"target":@"/bin/echo",@"registeredTarget":@"/bin/cat",@"suggestedName":@"docs-2",@"differentFields":@[@"command"]}]}];
        [ui apply:@{@"discoveryFinished":scan}];
        NSButton *migrate = (NSButton *)controlWithText(ui.detail, korean ? @"전환 내용 보기…" : @"Review switch…");
        NSCAssert(migrate, @"Import page should offer a preview");
        [migrate performClick:nil];
        NSCAssert([commands.lastObject[@"op"] isEqual:@"previewImport"],@"Switch preview must read the destination file");
        [ui apply:@{@"importPreview":@{@"id":@"candidate-42",@"registrationName":@"hub"}}];
        NSWindow *sheet = ui.window.attachedSheet;
        NSCAssert(sheet && ![commands.lastObject[@"op"] isEqual:@"importAndSwitch"], @"Preview must precede the write");
        [(NSButton *)controlWithText(sheet.contentView, korean ? @"백업 후 전환" : @"Back up and switch") performClick:nil];
        [[NSRunLoop currentRunLoop] runUntilDate:[NSDate dateWithTimeIntervalSinceNow:0.4]];
        NSDictionary *migrateCommand = @{@"op":@"importAndSwitch", @"id":@"candidate-42",@"registrationName":@"hub"};
        NSCAssert([commands.lastObject isEqual:migrateCommand], @"Switch must retain candidate identity");
        [(NSButton *)controlWithText(ui.detail,korean ? @"비교 및 해결…" : @"Compare…") performClick:nil];
        [ui apply:@{@"importPreview":@{@"id":@"conflict-id",@"registrationName":@"mcp-hub"}}];
        sheet = ui.window.attachedSheet;
        NSCAssert(controlWithText(sheet.contentView,@"MCP Hub · docs\n/bin/cat"),@"Existing command must be visible alongside the source");
        [(NSButton *)controlWithText(sheet.contentView,korean ? @"복사만 하기" : @"Import a copy") performClick:nil];
        [[NSRunLoop currentRunLoop] runUntilDate:[NSDate dateWithTimeIntervalSinceNow:0.4]];
        NSCAssert([commands.lastObject[@"op"] isEqual:@"import"] && [commands.lastObject[@"destinationName"] isEqual:@"docs-2"],@"Copy under a new name");
        [ui apply:@{@"switchUndo":@{@"id":@"last",@"client":@"Codex",@"name":@"Sample"}}];
        [(NSButton *)controlWithText(ui.detail,korean ? @"전환 되돌리기" : @"Undo switch") performClick:nil];
        NSCAssert([commands.lastObject[@"op"] isEqual:@"undoSwitch"] && [commands.lastObject[@"id"] isEqual:@"last"],@"Undo must use the switch receipt");
    }
    return 0;
}

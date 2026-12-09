#import "Localization.h"
#import "ToolInspector.h"
#import "ToolArguments.h"

static NSString *PrettyJSON(id value) {
    NSData *data = [NSJSONSerialization dataWithJSONObject:value
        options:NSJSONWritingPrettyPrinted | NSJSONWritingSortedKeys | NSJSONWritingFragmentsAllowed error:nil];
    return data ? [[NSString alloc] initWithData:data encoding:NSUTF8StringEncoding] : @"";
}

// Temporary attributes color the displayed text without touching its undo stack or selection.
static void HighlightJSON(NSTextView *text) {
    NSString *source = text.string;
    NSLayoutManager *layout = text.layoutManager;
    [layout removeTemporaryAttribute:NSForegroundColorAttributeName forCharacterRange:NSMakeRange(0, source.length)];
    static NSRegularExpression *tokens;
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        tokens = [NSRegularExpression regularExpressionWithPattern:
            @"(\"(?:\\\\.|[^\"\\\\])*\")(?=\\s*:)|(\"(?:\\\\.|[^\"\\\\])*\"?)|(-?\\b(?:0|[1-9][0-9]*)(?:\\.[0-9]+)?(?:[eE][+-]?[0-9]+)?\\b)|\\b(true|false|null)\\b"
            options:0 error:nil];
    });
    NSArray *colors = @[NSColor.systemBlueColor, NSColor.systemGreenColor, NSColor.systemOrangeColor, NSColor.systemPurpleColor];
    // Large tool results (e.g. base64 images) remain completely readable and copyable.
    [tokens enumerateMatchesInString:source options:0 range:NSMakeRange(0, MIN(source.length, 128 * 1024))
        usingBlock:^(NSTextCheckingResult *token, __unused NSMatchingFlags flags, __unused BOOL *stop) {
            for (NSUInteger group = 1; group <= colors.count; group++) {
                NSRange range = [token rangeAtIndex:group];
                if (range.location != NSNotFound) {
                    [layout addTemporaryAttribute:NSForegroundColorAttributeName value:colors[group-1] forCharacterRange:range];
                    break;
                }
            }
        }];
}

static void SetJSON(NSTextView *text, NSString *value) {
    text.string = value ?: @"";
    HighlightJSON(text);
}

static NSTextView *TextArea(BOOL editable, NSString *label) {
    NSTextView *text = [NSTextView new];
    text.editable = editable;
    text.selectable = YES;
    text.richText = NO;
    text.allowsUndo = editable;
    text.automaticQuoteSubstitutionEnabled = NO;
    text.automaticDashSubstitutionEnabled = NO;
    text.automaticTextReplacementEnabled = NO;
    text.automaticSpellingCorrectionEnabled = NO;
    text.font = [NSFont monospacedSystemFontOfSize:12 weight:NSFontWeightRegular];
    text.textContainerInset = NSMakeSize(8, 8);
    text.verticallyResizable = YES;
    text.autoresizingMask = NSViewWidthSizable;
    [text setAccessibilityLabel:label];
    return text;
}

static NSScrollView *Scroll(NSTextView *text) {
    NSScrollView *view = [NSScrollView new];
    view.borderType = NSBezelBorder;
    view.hasVerticalScroller = YES;
    view.autohidesScrollers = YES;
    view.documentView = text;
    return view;
}

static NSStackView *Column(void) {
    NSStackView *stack = [NSStackView new];
    stack.orientation = NSUserInterfaceLayoutOrientationVertical;
    stack.alignment = NSLayoutAttributeLeading;
    stack.spacing = 8;
    stack.edgeInsets = NSEdgeInsetsMake(12, 12, 12, 12);
    return stack;
}

static void FillWidth(NSStackView *stack, NSView *child) {
    [stack addArrangedSubview:child];
    [child.widthAnchor constraintEqualToAnchor:stack.widthAnchor
        constant:-(stack.edgeInsets.left + stack.edgeInsets.right)].active = YES;
}

@interface ToolFieldList : NSStackView
@end
@implementation ToolFieldList
- (BOOL)isFlipped { return YES; }
@end

@interface ToolInspector () <NSTextViewDelegate>
@property(copy) void (^send)(NSDictionary *);
@property(copy) NSString *pending;
@property(copy) NSDictionary *definition;
@property(strong) NSTextField *rawName, *agentName, *descriptionField;
@property(strong) NSTextView *schemaText, *arguments, *result;
@property(strong) NSSegmentedControl *schemaPicker;
@property(strong) NSTabView *tabs;
@property(strong) NSButton *fillExample;
@property(copy) NSString *example;
@property(copy) id lastSchema;
@property BOOL editedArguments;
@property(strong) NSTextField *status;
@property(strong) NSButton *run;
@end

@implementation ToolInspector
- (instancetype)initWithServer:(NSString *)server tool:(NSDictionary *)tool send:(void (^)(NSDictionary *))send {
    NSPanel *panel = [[NSPanel alloc] initWithContentRect:NSMakeRect(0, 0, 530, 435)
        styleMask:NSWindowStyleMaskTitled | NSWindowStyleMaskResizable backing:NSBackingStoreBuffered defer:NO];
    self = [super initWithWindow:panel];
    if (!self) return nil;
    _serverName = [server copy];
    _toolName = [tool[@"name"] copy];
    _send = [send copy];
    panel.title = HubText(@"Tool details");
    panel.contentMinSize = NSMakeSize(360, 330);

    NSStackView *body = Column();
    body.edgeInsets = NSEdgeInsetsMake(16, 18, 14, 18);
    panel.contentView = body;
    NSTextField *title = [NSTextField labelWithString:_toolName];
    title.font = [NSFont systemFontOfSize:19 weight:NSFontWeightSemibold];
    title.lineBreakMode = NSLineBreakByTruncatingMiddle;
    title.toolTip = _toolName;
    FillWidth(body, title);
    NSTextField *source = [NSTextField labelWithString:server];
    source.textColor = NSColor.secondaryLabelColor;
    FillWidth(body, source);

    NSTabView *tabs = self.tabs = [NSTabView new];
    FillWidth(body, tabs);
    NSTabViewItem *info = [[NSTabViewItem alloc] initWithIdentifier:@"details"];
    info.label = HubText(@"Details");
    ToolFieldList *fields = [ToolFieldList new];
    fields.orientation = NSUserInterfaceLayoutOrientationVertical;
    fields.alignment = NSLayoutAttributeLeading;
    fields.edgeInsets = NSEdgeInsetsMake(12, 12, 12, 12);
    self.rawName = [self addField:HubText(@"Tool name") to:fields];
    self.agentName = [self addField:HubText(@"Agent tool name") to:fields];
    self.descriptionField = [self addField:HubText(@"Description") to:fields];
    NSScrollView *infoScroll = [NSScrollView new];
    infoScroll.drawsBackground = NO;
    infoScroll.hasVerticalScroller = YES;
    infoScroll.autohidesScrollers = YES;
    fields.translatesAutoresizingMaskIntoConstraints = NO;
    infoScroll.documentView = fields;
    [NSLayoutConstraint activateConstraints:@[
        [fields.leadingAnchor constraintEqualToAnchor:infoScroll.contentView.leadingAnchor],
        [fields.trailingAnchor constraintEqualToAnchor:infoScroll.contentView.trailingAnchor],
        [fields.topAnchor constraintEqualToAnchor:infoScroll.contentView.topAnchor]
    ]];
    info.view = infoScroll;
    [tabs addTabViewItem:info];

    NSTabViewItem *schemaTab = [[NSTabViewItem alloc] initWithIdentifier:@"schema"];
    schemaTab.label = HubText(@"Schema");
    NSStackView *schemas = Column();
    self.schemaPicker = [NSSegmentedControl segmentedControlWithLabels:@[HubText(@"Input"), HubText(@"Output")]
        trackingMode:NSSegmentSwitchTrackingSelectOne target:self action:@selector(showSchema:)];
    self.schemaPicker.selectedSegment = 0;
    [schemas addArrangedSubview:self.schemaPicker];
    self.schemaText = TextArea(NO, HubText(@"JSON schema"));
    NSScrollView *schemaScroll = Scroll(self.schemaText);
    FillWidth(schemas, schemaScroll);
    [schemaScroll.bottomAnchor constraintEqualToAnchor:schemas.bottomAnchor constant:-12].active = YES;
    schemaTab.view = schemas;
    [tabs addTabViewItem:schemaTab];

    NSTabViewItem *test = [[NSTabViewItem alloc] initWithIdentifier:@"test"];
    test.label = HubText(@"Test Call");
    NSStackView *inputs = Column();
    self.fillExample = [NSButton buttonWithTitle:HubText(@"Fill Example") target:self action:@selector(fillArguments:)];
    NSStackView *editorHeader = [NSStackView stackViewWithViews:@[[NSTextField labelWithString:HubText(@"Arguments (JSON object)")], [NSView new], self.fillExample]];
    editorHeader.distribution = NSStackViewDistributionFill;
    FillWidth(inputs, editorHeader);
    self.arguments = TextArea(YES, HubText(@"Arguments"));
    self.arguments.delegate = self;
    self.arguments.string = @"{}";
    NSScrollView *editor = Scroll(self.arguments);
    FillWidth(inputs, editor);
    [editor.heightAnchor constraintGreaterThanOrEqualToConstant:52].active = YES;
    self.run = [NSButton buttonWithTitle:HubText(@"Run Tool") target:self action:@selector(runTool:)];
    self.run.identifier = @"run-tool";
    self.status = [NSTextField wrappingLabelWithString:@""];
    self.status.textColor = NSColor.secondaryLabelColor;
    self.status.font = [NSFont systemFontOfSize:NSFont.smallSystemFontSize];
    NSStackView *actions = [NSStackView stackViewWithViews:@[self.run, self.status]];
    FillWidth(inputs, actions);
    FillWidth(inputs, [NSTextField labelWithString:HubText(@"Response")]);
    self.result = TextArea(NO, HubText(@"Tool response"));
    NSScrollView *output = Scroll(self.result);
    FillWidth(inputs, output);
    [output.heightAnchor constraintEqualToAnchor:editor.heightAnchor multiplier:1.35].active = YES;
    // Top and bottom pins let the editors share the available height when the sheet resizes.
    [output.bottomAnchor constraintEqualToAnchor:inputs.bottomAnchor constant:-12].active = YES;
    test.view = inputs;
    [tabs addTabViewItem:test];

    NSButton *done = [NSButton buttonWithTitle:HubText(@"Done") target:self action:@selector(dismiss:)];
    done.keyEquivalent = @"\033";
    NSStackView *footer = [NSStackView stackViewWithViews:@[[NSView new], done]];
    footer.distribution = NSStackViewDistributionFill;
    FillWidth(body, footer);
    [footer.bottomAnchor constraintEqualToAnchor:body.bottomAnchor constant:-14].active = YES;
    [self updateTool:tool];
    return self;
}

- (void)selectTestCall { [self.tabs selectTabViewItemWithIdentifier:@"test"]; }

- (NSTextField *)addField:(NSString *)name to:(NSStackView *)column {
    NSTextField *label = [NSTextField labelWithString:name];
    label.font = [NSFont boldSystemFontOfSize:NSFont.smallSystemFontSize];
    label.textColor = NSColor.secondaryLabelColor;
    FillWidth(column, label);
    NSTextField *value = [NSTextField wrappingLabelWithString:@""];
    value.selectable = YES;
    [value setAccessibilityLabel:name];
    FillWidth(column, value);
    [column setCustomSpacing:3 afterView:label];
    [column setCustomSpacing:13 afterView:value];
    return value;
}

- (void)showSchema:(id)sender {
    id schema = self.definition[self.schemaPicker.selectedSegment == 1 ? @"outputSchema" : @"inputSchema"];
    SetJSON(self.schemaText, schema && schema != NSNull.null ? PrettyJSON(schema) : HubText(@"No schema provided."));
    [self.schemaText scrollRangeToVisible:NSMakeRange(0, 0)];
}

- (void)textDidChange:(NSNotification *)note {
    if (note.object == self.arguments) {
        self.editedArguments = YES;
        HighlightJSON(self.arguments);
    }
}

- (void)fillArguments:(id)sender {
    if (!self.example) return;
    SetJSON(self.arguments, self.example);
    self.editedArguments = NO;
}

- (void)updateTool:(NSDictionary *)tool {
    if (tool && [self.definition isEqual:tool]) return;
    self.run.enabled = !self.pending && [tool[@"enabled"] boolValue];
    if (!tool || ![tool[@"enabled"] boolValue]) {
        if (!self.pending) self.status.stringValue = tool ? HubText(@"Enable this tool to run it.") : HubText(@"Tool unavailable.");
    } else if (!self.definition || ![self.definition[@"enabled"] boolValue]) {
        if (!self.pending) self.status.stringValue = @"";
    }
    // Keep the last definition available for inspection if the server disconnects.
    if (!tool) { self.definition = nil; return; }
    self.definition = tool;
    NSString *desc = tool[@"description"];
    self.rawName.stringValue = self.toolName;
    self.agentName.stringValue = [tool[@"public_name"] isKindOfClass:NSString.class] ? tool[@"public_name"] : self.toolName;
    self.descriptionField.stringValue = [desc isKindOfClass:NSString.class] && desc.length ? desc : HubText(@"No description provided.");
    BOOL hasOutput = tool[@"outputSchema"] && tool[@"outputSchema"] != NSNull.null;
    [self.schemaPicker setEnabled:hasOutput forSegment:1];
    if (!hasOutput) self.schemaPicker.selectedSegment = 0;
    [self showSchema:nil];

    id input = tool[@"inputSchema"] ?: NSNull.null;
    if (![input isEqual:self.lastSchema]) {
        self.lastSchema = input;
        NSDictionary *args = HubExampleArguments(input);
        self.example = args ? PrettyJSON(args) : nil;
        self.fillExample.enabled = args != nil;
        if (!self.editedArguments) SetJSON(self.arguments, self.example ?: @"{}");
        if (!args && self.run.enabled) self.status.stringValue = HubText(@"Enter arguments for this schema.");
    }
}
- (void)runTool:(id)sender {
    if (self.pending || ![self.definition[@"enabled"] boolValue]) return;
    NSError *error = nil;
    id args = [NSJSONSerialization JSONObjectWithData:[self.arguments.string dataUsingEncoding:NSUTF8StringEncoding]
        options:NSJSONReadingFragmentsAllowed error:&error];
    if (![args isKindOfClass:NSDictionary.class]) {
        self.status.stringValue = HubText(@"Invalid arguments");
        self.result.string = error.userInfo[NSDebugDescriptionErrorKey] ?: HubText(@"Enter a JSON object, for example {}.");
        return;
    }
    self.pending = NSUUID.UUID.UUIDString;
    self.run.enabled = NO;
    self.status.stringValue = HubText(@"Running…");
    self.result.string = @"";
    self.send(@{@"op":@"testTool", @"requestId":self.pending, @"name":self.serverName,
        @"tool":self.toolName, @"arguments":args});
}
- (void)receive:(NSDictionary *)event {
    if (![self.pending isEqual:event[@"toolCall"]]) return;
    self.pending = nil;
    self.run.enabled = [self.definition[@"enabled"] boolValue];
    NSDictionary *result = event[@"result"];
    self.status.stringValue = event[@"error"] ? HubText(@"Call failed") :
        [result[@"isError"] boolValue] ? HubText(@"Tool returned an error") : HubText(@"Response received");
    SetJSON(self.result, PrettyJSON(event[@"error"] ?: result));
    [self.result scrollRangeToVisible:NSMakeRange(0, 0)];
}
- (void)gatewayStopped {
    if (self.pending) [self receive:@{@"toolCall":self.pending, @"error":@{@"message":HubText(@"Gateway stopped.")}}];
    [self updateTool:nil];
}
- (void)dismiss:(id)sender { [self.window.sheetParent endSheet:self.window]; }
@end

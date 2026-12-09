#import "Localization.h"
#import "ServerEditor.h"

@interface ServerEditor ()
@property(copy) void (^send)(NSDictionary *);
@property(strong) NSTextField *nameField, *commandField, *urlField, *argsField, *optionsField, *feedback;
@property(strong) NSPopUpButton *transport;
@property(strong) NSButton *save, *cancel, *oauth;
@property(strong) NSStackView *form, *commandRow, *urlRow, *argsRow;
@property BOOL saving;
@end

@implementation ServerEditor
- (NSStackView *)row:(NSString *)label control:(NSView *)control {
    NSTextField *title = [NSTextField labelWithString:label];
    [title.widthAnchor constraintEqualToConstant:125].active = YES;
    [control setAccessibilityLabel:label];
    NSStackView *row = [NSStackView stackViewWithViews:@[title, control]];
    row.alignment = NSLayoutAttributeCenterY;
    row.distribution = NSStackViewDistributionFill;
    [self.form addArrangedSubview:row];
    [row.widthAnchor constraintEqualToAnchor:self.form.widthAnchor constant:-40].active = YES;
    return row;
}
- (NSTextField *)field:(NSString *)placeholder {
    NSTextField *field = [NSTextField textFieldWithString:@""];
    field.placeholderString = placeholder;
    return field;
}
- (instancetype)initWithSend:(void (^)(NSDictionary *))send {
    NSPanel *panel = [[NSPanel alloc] initWithContentRect:NSMakeRect(0, 0, 510, 340)
        styleMask:NSWindowStyleMaskTitled backing:NSBackingStoreBuffered defer:NO];
    self = [super initWithWindow:panel];
    if (!self) return nil;
    self.send = send;
    panel.title = HubText(@"Add Server");
    self.form = [NSStackView new];
    self.form.orientation = NSUserInterfaceLayoutOrientationVertical;
    self.form.alignment = NSLayoutAttributeLeading;
    self.form.spacing = 10;
    self.form.edgeInsets = NSEdgeInsetsMake(18,20,18,20);
    panel.contentView = self.form;
    NSTextField *heading = [NSTextField labelWithString:HubText(@"Add Server")];
    heading.font = [NSFont systemFontOfSize:19 weight:NSFontWeightSemibold];
    [self.form addArrangedSubview:heading];
    self.nameField = [self field:HubText(@"Server name")];
    [self row:HubText(@"Name") control:self.nameField];
    self.transport = [NSPopUpButton new];
    [self.transport addItemsWithTitles:@[HubText(@"Local process (stdio)"), @"Streamable HTTP", @"HTTP + SSE"]];
    self.transport.target = self;
    self.transport.action = @selector(transportChanged:);
    [self row:HubText(@"Transport") control:self.transport];
    self.commandField = [self field:@"/path/to/server"];
    self.commandRow = [self row:HubText(@"Executable") control:self.commandField];
    self.argsField = [self field:@"[\"--stdio\"]"];
    self.argsRow = [self row:HubText(@"Arguments (JSON)") control:self.argsField];
    self.urlField = [self field:@"https://example.com/mcp"];
    self.urlRow = [self row:@"URL" control:self.urlField];
    self.oauth = [NSButton checkboxWithTitle:HubText(@"Use browser OAuth") target:nil action:nil];
    [self.form addArrangedSubview:self.oauth];
    self.optionsField = [self field:HubText(@"Optional JSON object")];
    [self row:HubText(@"Other settings") control:self.optionsField];
    self.feedback = [NSTextField wrappingLabelWithString:@""];
    self.feedback.textColor = NSColor.systemRedColor;
    [self.form addArrangedSubview:self.feedback];
    [self.feedback.widthAnchor constraintEqualToAnchor:self.form.widthAnchor constant:-40].active = YES;
    self.cancel = [NSButton buttonWithTitle:HubText(@"Cancel") target:self action:@selector(dismiss:)];
    self.cancel.keyEquivalent = @"\033";
    self.save = [NSButton buttonWithTitle:HubText(@"Add Server") target:self action:@selector(addServer:)];
    self.save.keyEquivalent = @"\r";
    NSStackView *buttons = [NSStackView stackViewWithViews:@[[NSView new], self.cancel, self.save]];
    buttons.distribution = NSStackViewDistributionFill;
    [self.form addArrangedSubview:buttons];
    [buttons.widthAnchor constraintEqualToAnchor:self.form.widthAnchor constant:-40].active = YES;
    panel.initialFirstResponder = self.nameField;
    [self transportChanged:nil];
    return self;
}
- (void)transportChanged:(id)sender {
    BOOL local = self.transport.indexOfSelectedItem == 0;
    self.commandRow.hidden = self.argsRow.hidden = !local;
    self.urlRow.hidden = self.oauth.hidden = local;
    self.optionsField.placeholderString = [NSString stringWithFormat:HubText(@"e.g. %@"), local ? @"{\"cwd\":\"/path/to/project\"}" : @"{\"bearerTokenEnv\":\"API_TOKEN\"}"];
}
- (void)addServer:(id)sender {
    if (self.saving) return;
    NSCharacterSet *space = NSCharacterSet.whitespaceAndNewlineCharacterSet;
    NSString *name = [self.nameField.stringValue stringByTrimmingCharactersInSet:space];
    BOOL local = self.transport.indexOfSelectedItem == 0;
    NSString *endpoint = [(local ? self.commandField : self.urlField).stringValue stringByTrimmingCharactersInSet:space];
    if (!name.length || !endpoint.length) {
        self.feedback.stringValue = local ? HubText(@"Enter a name and an executable.") : HubText(@"Enter a name and a URL.");
        return;
    }
    NSMutableDictionary *entry = [NSMutableDictionary dictionary];
    NSString *other = [self.optionsField.stringValue stringByTrimmingCharactersInSet:space];
    if (other.length) {
        id parsed = [NSJSONSerialization JSONObjectWithData:[other dataUsingEncoding:NSUTF8StringEncoding] options:0 error:nil];
        if (![parsed isKindOfClass:NSDictionary.class]) { self.feedback.stringValue = HubText(@"Other settings must be a JSON object."); return; }
        for (NSString *key in @[@"command",@"url",@"args",@"type"]) {
            if (parsed[key]) { self.feedback.stringValue = [NSString stringWithFormat:HubText(@"Use the form to set %@."),key]; return; }
        }
        [entry addEntriesFromDictionary:parsed];
    }
    if (local) {
        entry[@"command"] = endpoint;
        NSString *args = [self.argsField.stringValue stringByTrimmingCharactersInSet:space];
        if (args.length) {
            id parsed = [NSJSONSerialization JSONObjectWithData:[args dataUsingEncoding:NSUTF8StringEncoding] options:0 error:nil];
            if (![parsed isKindOfClass:NSArray.class]) { self.feedback.stringValue = HubText(@"Arguments must be a JSON array of strings."); return; }
            entry[@"args"] = parsed;
        }
    } else {
        entry[@"url"] = endpoint;
        entry[@"type"] = self.transport.indexOfSelectedItem == 1 ? @"http" : @"sse";
        if (self.oauth.state == NSControlStateValueOn) entry[@"auth"] = @"oauth";
    }
    self.saving = YES;
    self.save.enabled = self.cancel.enabled = NO;
    self.feedback.stringValue = @"";
    self.send(@{@"op":@"addServer", @"name":name, @"entry":entry});
}
- (void)finishedWithError:(NSString *)error {
    self.saving = NO;
    self.save.enabled = self.cancel.enabled = YES;
    if (error) self.feedback.stringValue = HubMessage(error);
    else [self dismiss:nil];
}
- (void)dismiss:(id)sender { [self.window.sheetParent endSheet:self.window]; }
@end

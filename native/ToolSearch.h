#import <AppKit/AppKit.h>

@interface ToolSearch : NSView
- (instancetype)initWithOpen:(void (^)(NSString *server, NSString *tool, BOOL testCall))open;
- (void)updateServers:(NSArray<NSDictionary *> *)servers;
- (void)focusSearch;
@end

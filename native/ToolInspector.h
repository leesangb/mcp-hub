#import <AppKit/AppKit.h>

@interface ToolInspector : NSWindowController
@property(readonly, copy) NSString *serverName, *toolName;
- (instancetype)initWithServer:(NSString *)server tool:(NSDictionary *)tool send:(void (^)(NSDictionary *))send;
- (void)updateTool:(NSDictionary *)tool;
- (void)receive:(NSDictionary *)event;
- (void)gatewayStopped;
- (void)selectTestCall;
@end

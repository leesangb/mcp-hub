#import <AppKit/AppKit.h>

@interface ServerEditor : NSWindowController
- (instancetype)initWithSend:(void (^)(NSDictionary *))send;
- (void)finishedWithError:(NSString *)error;
@end

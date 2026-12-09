#import "Localization.h"

NSString *HubMessage(NSString *message) {
    if (!message.length) return message;
    NSString *localized = HubText(message);
    if (![localized isEqualToString:message]) return localized;

    // Broker diagnostics include file paths, server names and configuration keys verbatim.
    NSRange backup = [message rangeOfString:@" Backup: "];
    if ([message hasPrefix:@"Hub installed in "] && backup.location != NSNotFound) {
        NSString *result = HubMessage([message substringToIndex:backup.location]);
        NSString *path = [message substringFromIndex:NSMaxRange(backup)];
        return [NSString stringWithFormat:@"%@ %@", result, [NSString stringWithFormat:HubText(@"Backup: %@"), path]];
    }
    for (NSString *pattern in @[
        @"Missing environment variable %@", @"Hub is already installed in %@.",
        @"Hub installed in %@. Reload the client to connect.", @"A different entry named hub already exists in %@",
        @"Could not read card %@", @"Could not read %@", @"%@ has an unsupported setting",
        @"%@ requires endpoint variables", @"%@ requires header configuration in Edit config",
        @"To inspect the external card, paste its URL: %@", @"Expected string array for %@",
        @"Expected string map for %@", @"Expected boolean for %@", @"Expected string for %@",
        @"Review the existing hub registration: %@", @"Unsupported server setting %@", @"Duplicate configuration key: %@"
    ]) {
        NSRange slot = [pattern rangeOfString:@"%@"];
        NSString *prefix = [pattern substringToIndex:slot.location];
        NSString *suffix = [pattern substringFromIndex:NSMaxRange(slot)];
        if (message.length >= prefix.length + suffix.length &&
            [message hasPrefix:prefix] && [message hasSuffix:suffix]) {
            NSString *value = [message substringWithRange:NSMakeRange(prefix.length, message.length - prefix.length - suffix.length)];
            return [NSString stringWithFormat:HubText(pattern), value];
        }
    }
    return message;
}
